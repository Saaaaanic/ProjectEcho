//! NVENC 12.1 over D3D11. All driver calls stay on the device owner thread.
use anyhow::{Context, Result, ensure};
use rusty_nvenc::abi::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::{
    Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::*, Threading::*},
};
type Ptr = *mut c_void;
pub const COUNT: usize = 4;

// NV_ENC_EVENT_PARAMS is opaque in rusty_nvenc. Layout from nvEncodeAPI.h v12.1.
#[repr(C)]
struct EventParams {
    version: u32,
    reserved: u32,
    event: Ptr,
    padding: [u32; 253],
    pointers: [Ptr; 64],
}
impl EventParams {
    fn new(event: Ptr) -> Self {
        Self {
            version: struct_version(1),
            reserved: 0,
            event,
            padding: [0; 253],
            pointers: [null_mut(); 64],
        }
    }
}
#[derive(Default)]
struct Slot {
    registered: Ptr,
    mapped: Ptr,
    output: Ptr,
    event: Ptr,
    armed: bool,
}
pub struct Encoder {
    api: NV_ENCODE_API_FUNCTION_LIST,
    session: Ptr,
    slots: [Slot; COUNT],
    width: u32,
    height: u32,
    fps: u32,
    _textures: [ID3D11Texture2D; COUNT],
}
macro_rules! call {
    ($s:ident,$f:ident,$($arg:expr),*) => {{
        let status=$s.api.$f.context(stringify!($f))?($s.session,$($arg),*);
        ensure!(status==NV_ENC_SUCCESS,"{} returned NVENC status {}",stringify!($f),status.0);
    }}
}
impl Encoder {
    pub fn new(
        device: &ID3D11Device,
        textures: [ID3D11Texture2D; COUNT],
        width: u32,
        height: u32,
        fps: u32,
        rate: u32,
    ) -> Result<Self> {
        // Only the system driver can supply this API. It stays loaded for the worker lifetime.
        unsafe {
            static CREATE: std::sync::OnceLock<Option<NvEncodeAPICreateInstanceFn>> =
                std::sync::OnceLock::new();
            let create = CREATE
                .get_or_init(|| {
                    let dll = LoadLibraryExW(
                        windows_sys::w!("nvEncodeAPI64.dll"),
                        null_mut(),
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    );
                    if dll.is_null() {
                        return None;
                    }
                    let proc = GetProcAddress(dll, c"NvEncodeAPICreateInstance".as_ptr().cast())?;
                    Some(std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        NvEncodeAPICreateInstanceFn,
                    >(proc))
                })
                .context("NVIDIA encoder driver unavailable")?;
            let mut api = NV_ENCODE_API_FUNCTION_LIST::ZERO;
            api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
            ensure!(
                create(&mut api) == NV_ENC_SUCCESS,
                "Driver does not support NVENC 12.1"
            );
            let mut open = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS::ZERO;
            open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
            open.deviceType = NV_ENC_DEVICE_TYPE_DIRECTX;
            open.device = device.as_raw();
            open.apiVersion = NVENCAPI_VERSION;
            let mut session = null_mut();
            let status =
                api.nvEncOpenEncodeSessionEx.context("NVENC open")?(&mut open, &mut session);
            ensure!(
                status == NV_ENC_SUCCESS && !session.is_null(),
                "NVENC open failed ({})",
                status.0
            );
            let mut enc = Self {
                api,
                session,
                slots: Default::default(),
                width,
                height,
                fps,
                _textures: textures,
            };
            let mut preset = NV_ENC_PRESET_CONFIG::ZERO;
            preset.version = NV_ENC_PRESET_CONFIG_VER;
            preset.presetCfg.version = NV_ENC_CONFIG_VER;
            let mut init = NV_ENC_INITIALIZE_PARAMS::ZERO;
            init.version = NV_ENC_INITIALIZE_PARAMS_VER;
            init.encodeGUID = NV_ENC_CODEC_H264_GUID;
            init.presetGUID = NV_ENC_PRESET_P2_GUID;
            init.tuningInfo = NV_ENC_TUNING_INFO_LOW_LATENCY;
            call!(
                enc,
                nvEncGetEncodePresetConfigEx,
                init.encodeGUID,
                init.presetGUID,
                init.tuningInfo,
                &mut preset
            );
            let cfg = &mut preset.presetCfg;
            cfg.gopLength = fps;
            cfg.frameIntervalP = 1;
            cfg.encodeCodecConfig.h264Config.idrPeriod = fps;
            cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
            cfg.rcParams.averageBitRate = rate * 1_000_000;
            init.encodeWidth = width;
            init.encodeHeight = height;
            init.darWidth = width;
            init.darHeight = height;
            init.frameRateNum = fps;
            init.frameRateDen = 1;
            init.enablePTD = 1;
            init.enableEncodeAsync = 1;
            init.encodeConfig = cfg;
            call!(enc, nvEncInitializeEncoder, &mut init);
            for (s, tex) in enc.slots.iter_mut().zip(&enc._textures) {
                let mut reg = NV_ENC_REGISTER_RESOURCE::ZERO;
                reg.version = NV_ENC_REGISTER_RESOURCE_VER;
                reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
                reg.width = width;
                reg.height = height;
                reg.resourceToRegister = tex.as_raw();
                reg.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
                call!(enc, nvEncRegisterResource, &mut reg);
                s.registered = reg.registeredResource;
                let mut out = NV_ENC_CREATE_BITSTREAM_BUFFER::ZERO;
                out.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
                call!(enc, nvEncCreateBitstreamBuffer, &mut out);
                s.output = out.bitstreamBuffer;
                s.event = CreateEventW(null_mut(), 0, 0, null_mut());
                ensure!(!s.event.is_null(), "NVENC completion event");
                let mut params = EventParams::new(s.event);
                call!(enc, nvEncRegisterAsyncEvent, (&raw mut params).cast());
                s.armed = true;
            }
            Ok(enc)
        }
    }

    pub fn submit(&mut self, slot: usize, n: u64) -> Result<()> {
        let s = &mut self.slots[slot];
        ensure!(s.mapped.is_null(), "Busy encoder slot");
        unsafe {
            let mut map = NV_ENC_MAP_INPUT_RESOURCE::ZERO;
            map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
            map.registeredResource = s.registered;
            call!(self, nvEncMapInputResource, &mut map);
            s.mapped = map.mappedResource;
            let mut pic = NV_ENC_PIC_PARAMS::ZERO;
            pic.version = NV_ENC_PIC_PARAMS_VER;
            pic.inputWidth = self.width;
            pic.inputHeight = self.height;
            pic.inputBuffer = s.mapped;
            pic.bufferFmt = map.mappedBufferFmt;
            pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
            pic.outputBitstream = s.output;
            pic.completionEvent = s.event;
            pic.inputTimeStamp = n;
            pic.inputDuration = 1;
            if n.is_multiple_of(self.fps as u64) {
                pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR.0 | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS.0;
            }
            call!(self, nvEncEncodePicture, &mut pic);
        }
        Ok(())
    }

    pub fn receive(&mut self, slot: usize, n: u64, wait: bool) -> Result<Option<Vec<u8>>> {
        let s = &mut self.slots[slot];
        unsafe {
            let result = WaitForSingleObject(s.event, if wait { 2000 } else { 0 });
            if !wait && result == WAIT_TIMEOUT {
                return Ok(None);
            }
            ensure!(result == WAIT_OBJECT_0, "NVENC stalled");
            let mut lock = NV_ENC_LOCK_BITSTREAM::ZERO;
            lock.version = NV_ENC_LOCK_BITSTREAM_VER;
            lock.outputBitstream = s.output;
            call!(self, nvEncLockBitstream, &mut lock);
            let len = lock.bitstreamSizeInBytes as usize;
            let bytes = if !lock.bitstreamBufferPtr.is_null()
                && (1..=4 * 1024 * 1024).contains(&len)
            {
                Some(std::slice::from_raw_parts(lock.bitstreamBufferPtr.cast::<u8>(), len).to_vec())
            } else {
                None
            };
            call!(self, nvEncUnlockBitstream, s.output);
            call!(self, nvEncUnmapInputResource, s.mapped);
            s.mapped = null_mut();
            ensure!(
                lock.outputTimeStamp == n && bytes.is_some(),
                "Invalid or reordered H.264 packet"
            );
            Ok(bytes)
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            for s in &self.slots {
                if !s.mapped.is_null()
                    && let Some(f) = self.api.nvEncUnmapInputResource
                {
                    f(self.session, s.mapped);
                }
                if s.armed
                    && let Some(f) = self.api.nvEncUnregisterAsyncEvent
                {
                    let mut params = EventParams::new(s.event);
                    f(self.session, (&raw mut params).cast());
                }
                if !s.event.is_null() {
                    CloseHandle(s.event);
                }
                if !s.output.is_null()
                    && let Some(f) = self.api.nvEncDestroyBitstreamBuffer
                {
                    f(self.session, s.output);
                }
                if !s.registered.is_null()
                    && let Some(f) = self.api.nvEncUnregisterResource
                {
                    f(self.session, s.registered);
                }
            }
            if let Some(f) = self.api.nvEncDestroyEncoder {
                f(self.session);
            }
        }
    }
}
