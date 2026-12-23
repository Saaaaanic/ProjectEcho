use super::nvenc::COUNT;
use anyhow::{Context, Result, bail, ensure};
use std::mem::ManuallyDrop;
use windows::{
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::HMONITOR,
        },
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop},
    },
    core::{self, Interface},
};

pub struct Gpu {
    pub device: ID3D11Device,
    context: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    processor: ID3D11VideoProcessor,
    caps: ID3D11VideoProcessorEnumerator,
    output: Vec<ID3D11VideoProcessorOutputView>,
    pub textures: [ID3D11Texture2D; COUNT],
}
fn adapter(monitor: HMONITOR) -> Result<IDXGIAdapter1> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else {
                break;
            };
            if a.GetDesc1()?.VendorId != 0x10de {
                continue;
            }
            if monitor.0.is_null() {
                return Ok(a);
            }
            for j in 0.. {
                let Ok(display) = a.EnumOutputs(j) else { break };
                if display.GetDesc()?.Monitor == monitor {
                    if let Ok(o) = display.cast::<IDXGIOutput6>() {
                        ensure!(
                            o.GetDesc1()?.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                            "Native trial supports SDR displays only"
                        );
                    }
                    return Ok(a);
                }
            }
        }
        bail!("Selected monitor is not attached to an NVIDIA adapter")
    }
}
impl Gpu {
    pub fn new(
        monitor: HMONITOR,
        src: [u32; 2],
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self> {
        unsafe {
            let a = adapter(monitor)?;
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &a.cast::<IDXGIAdapter>()?,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.context("D3D11 device")?;
            let context = context.context("D3D11 context")?;
            let video: ID3D11VideoDevice = device.cast()?;
            let rate = DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            };
            let caps =
                video.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: rate,
                    OutputFrameRate: rate,
                    InputWidth: src[0],
                    InputHeight: src[1],
                    OutputWidth: width,
                    OutputHeight: height,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                })?;
            let processor = video.CreateVideoProcessor(&caps, 0)?;
            let v: ID3D11VideoContext1 = context.cast()?;
            v.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            v.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            v.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            let w = width.min(height * src[0] / src[1]) & !1;
            let h = height.min(width * src[1] / src[0]) & !1;
            let x = ((width - w) / 2) as i32;
            let y = ((height - h) / 2) as i32;
            v.VideoProcessorSetStreamDestRect(
                &processor,
                0,
                true,
                Some(&RECT {
                    left: x,
                    top: y,
                    right: x + w as i32,
                    bottom: y + h as i32,
                }),
            );
            let mut output = Vec::new();
            let mut textures = Vec::new();
            for _ in 0..COUNT {
                let mut tex = None;
                device
                    .CreateTexture2D(
                        &D3D11_TEXTURE2D_DESC {
                            Width: width,
                            Height: height,
                            Format: DXGI_FORMAT_NV12,
                            MipLevels: 1,
                            ArraySize: 1,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                            ..Default::default()
                        },
                        None,
                        Some(&mut tex),
                    )
                    .context("NV12 texture")?;
                let tex = tex.context("NV12 texture missing")?;
                let mut view = None;
                video.CreateVideoProcessorOutputView(
                    &tex,
                    &caps,
                    &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    },
                    Some(&mut view),
                )?;
                output.push(view.context("NV12 view")?);
                textures.push(tex);
            }
            Ok(Self {
                device,
                context,
                video,
                processor,
                caps,
                output,
                textures: textures
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Texture pool"))?,
            })
        }
    }
    pub fn convert(&self, texture: &ID3D11Texture2D, i: usize) -> Result<()> {
        unsafe {
            let mut input = None;
            self.video
                .CreateVideoProcessorInputView(
                    texture,
                    &self.caps,
                    &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    },
                    Some(&mut input),
                )
                .context("Capture surface input")?;
            let v: ID3D11VideoContext = self.context.cast()?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let result = v.VideoProcessorBlt(
                &self.processor,
                &self.output[i],
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result?;
        }
        Ok(())
    }
    pub fn upload_nv12(&self, slot: usize, pixels: &[u8]) -> Result<()> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.textures[slot].GetDesc(&mut desc);
            ensure!(
                pixels.len() == desc.Width as usize * desc.Height as usize * 3 / 2,
                "Incomplete NV12 image"
            );
            self.context.UpdateSubresource(
                &self.textures[slot],
                0,
                None,
                pixels.as_ptr().cast(),
                desc.Width,
                0,
            );
        }
        Ok(())
    }
    pub fn repeat(&self, slot: usize, prev: usize) {
        unsafe {
            self.context
                .CopyResource(&self.textures[slot], &self.textures[prev])
        }
    }
    pub fn test_texture(&self, w: u32, h: u32) -> Result<ID3D11Texture2D> {
        let pixels: Vec<u32> = (0..w * h)
            .map(|p| 0xff000000 | ((p % w) * 255 / w) << 16 | ((p / w) * 255 / h) << 8)
            .collect();
        let mut tex = None;
        unsafe {
            self.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    MipLevels: 1,
                    ArraySize: 1,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                },
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr().cast(),
                    SysMemPitch: w * 4,
                    SysMemSlicePitch: 0,
                }),
                Some(&mut tex),
            )?;
        }
        tex.context("Test input")
    }
}

pub fn item(monitor: HMONITOR) -> Result<GraphicsCaptureItem> {
    let factory = core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    Ok(unsafe { factory.CreateForMonitor(monitor)? })
}
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
pub struct Capture {
    closed: Arc<AtomicBool>,
    token: i64,
    size: windows::Graphics::SizeInt32,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: GraphicsCaptureItem,
}
impl Capture {
    pub fn start(gpu: &Gpu, item: GraphicsCaptureItem, border: bool) -> Result<Self> {
        let device: IDirect3DDevice = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)?.cast()?
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item.Size()?,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        // Border policy is controlled by Windows. Keep recording if the request fails.
        if let Err(err) = session.SetIsBorderRequired(border) {
            eprintln!("Windows could not apply the capture border preference: {err}");
        }
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let token = item.Closed(&windows::Foundation::TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Release);
            Ok(())
        }))?;
        let size = item.Size()?;
        session.StartCapture()?;
        Ok(Self {
            pool,
            closed,
            token,
            size,
            session,
            item,
        })
    }
    pub fn latest(&self, gpu: &Gpu, slot: usize, deadline: Option<f64>) -> Result<Option<f64>> {
        ensure!(!self.closed.load(Ordering::Acquire), "Capture item closed");
        unsafe {
            gpu.device.GetDeviceRemovedReason()?;
        }
        let mut latest = None;
        for _ in 0..2 {
            match self.pool.TryGetNextFrame() {
                Ok(f) => latest = Some(f),
                Err(e) if e.code() == E_POINTER || e.code().is_ok() => break,
                Err(e) => return Err(e.into()),
            }
        }
        let Some(f) = latest else { return Ok(None) };
        ensure!(f.ContentSize()? == self.size, "Monitor size changed");
        let timestamp = f.SystemRelativeTime()?.Duration as f64 / 1e7;
        // A late scheduler wake must never backdate a new image across a hotkey.
        if deadline.is_some_and(|end| timestamp >= end) {
            f.Close()?;
            return Ok(None);
        }
        let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
        gpu.convert(&unsafe { access.GetInterface()? }, slot)?;
        f.Close()?;
        Ok(Some(timestamp))
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
