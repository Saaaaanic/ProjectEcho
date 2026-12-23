use anyhow::Result;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use windows::Win32::{Devices::Display::*, System::Com::*, UI::Shell::*};
use windows_sys::Win32::{Foundation::*, System::Threading::*};

fn text(data: &[u16]) -> String {
    String::from_utf16_lossy(data)
        .trim_matches('\0')
        .trim()
        .to_owned()
}

pub fn monitors() -> HashMap<String, (String, String)> {
    let mut names = HashMap::new();
    unsafe {
        let mut count = 0;
        let mut modes = 0;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut count, &mut modes).is_err() {
            return names;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); count as usize];
        let mut info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut count,
            paths.as_mut_ptr(),
            &mut modes,
            info.as_mut_ptr(),
            None,
        )
        .is_err()
        {
            return names;
        }
        for path in paths.into_iter().take(count as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as _,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as _,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) == 0
                && DisplayConfigGetDeviceInfo(&mut target.header) == 0
            {
                let name = text(&target.monitorFriendlyDeviceName);
                let key = text(&target.monitorDevicePath).to_ascii_lowercase();
                if !key.is_empty() {
                    names.insert(text(&src.viewGdiDeviceName), (key, name));
                }
            }
        }
    }
    names
}

pub fn folder(owner: usize) -> Result<Option<String>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        )?;
        if let Err(err) = dialog.Show(Some(windows::Win32::Foundation::HWND(owner as _))) {
            if err.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(err.into());
        }
        let ptr = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let result = ptr.to_string();
        CoTaskMemFree(Some(ptr.0.cast()));
        Ok(Some(result?))
    }
}

fn value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut parts = line.split('"');
    (parts.nth(1)? == key).then(|| parts.nth(1)).flatten()
}
fn steam_title(apps: &Path, folder: &str) -> Option<String> {
    for item in fs::read_dir(apps).ok()?.flatten() {
        let path = item.path();
        if path.extension().is_none_or(|s| s != "acf") {
            continue;
        }
        let Ok(data) = fs::read_to_string(path) else {
            continue;
        };
        if data
            .lines()
            .filter_map(|s| value(s, "installdir"))
            .any(|v| v.eq_ignore_ascii_case(folder))
        {
            return data
                .lines()
                .find_map(|s| value(s, "name"))
                .map(String::from);
        }
    }
    None
}
fn game_title(path: &Path) -> Option<String> {
    for dir in path.ancestors().skip(1) {
        let parent = dir.parent()?;
        let folder = dir.file_name()?.to_str()?;
        let key = parent
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match key.as_str() {
            "common" if parent.parent()?.ends_with("steamapps") => {
                return steam_title(parent.parent()?, folder).or_else(|| Some(folder.into()));
            }
            "games"
            | "gog games"
            | "xboxgames"
            | "riot games"
            | "ea games"
            | "ubisoft game launcher" => return Some(folder.into()),
            _ => (),
        }
    }
    None
}
fn resolve(path: &Path) -> Option<String> {
    if let Some(root) = std::env::var_os("ProgramData") {
        let manifests = PathBuf::from(root).join("Epic/EpicGamesLauncher/Data/Manifests");
        for entry in fs::read_dir(manifests).into_iter().flatten().flatten() {
            if entry.path().extension().is_none_or(|e| e != "item") {
                continue;
            }
            let Ok(data) = fs::read(entry.path()) else {
                continue;
            };
            let Ok(item) = serde_json::from_slice::<serde_json::Value>(&data) else {
                continue;
            };
            if let Some(loc) = item["InstallLocation"].as_str()
                && !loc.is_empty()
                && path.starts_with(loc)
                && let Some(title) = item["DisplayName"].as_str()
            {
                return Some(title.into());
            }
        }
    }
    game_title(path)
}
#[derive(Default)]
pub struct Detector {
    last: Option<(u32, String)>,
}
impl Detector {
    pub fn detect(&mut self, pid: u32, mappings: &str) -> String {
        if let Some((id, name)) = &self.last
            && *id == pid
        {
            return name.clone();
        }
        let path = unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return "Desktop".into();
            }
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            if ok == 0 {
                return "Desktop".into();
            }
            PathBuf::from(text(&path[..len as usize]))
        };
        let exe = path.file_name().unwrap_or_default().to_string_lossy();
        let name = mappings
            .split(';')
            .filter_map(|s| s.split_once('='))
            .find(|(e, _)| e.trim().eq_ignore_ascii_case(&exe))
            .map(|(_, n)| n.trim().to_owned())
            .or_else(|| resolve(&path))
            .unwrap_or_else(|| "Desktop".into());
        let name = name
            .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], " ")
            .trim_matches([' ', '.'])
            .to_string();
        let name = if name.is_empty() {
            "Desktop".into()
        } else {
            name
        };
        self.last = Some((pid, name.clone()));
        name
    }
}

// Called on a dedicated STA so the Shell cannot stall the recording timer.
pub fn recycle(paths: &[PathBuf]) -> Result<()> {
    use anyhow::{Context, ensure};
    use windows::core::HSTRING;
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOF_SILENT
                | FOF_NOCONFIRMATION
                | FOF_WANTNUKEWARNING
                | FOF_NOERRORUI,
        )?;
        for path in paths {
            let data = path.with_extension("echo");
            ensure!(
                path.extension().is_some_and(|s| s == "mp4")
                    && path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .starts_with("Echo-")
                    && path.symlink_metadata()?.is_file()
                    && data.symlink_metadata()?.is_dir()
                    && data.join("clip.json").is_file(),
                "Clip unavailable or not managed by ProjectEcho"
            );
            for entry in fs::read_dir(&data)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                ensure!(
                    entry.file_type()?.is_file()
                        && (matches!(name.as_ref(), "cover.jpg" | "clip.json" | "render.log")
                            || name
                                .strip_suffix(".flac")
                                .is_some_and(|v| v.parse::<usize>().is_ok())),
                    "Unexpected files in clip folder. Nothing removed"
                );
            }
            for file in [path, &data] {
                // Shell parsing rejects mixed separators accepted by Rust's file APIs.
                let native: PathBuf = file.components().collect();
                let item: IShellItem =
                    SHCreateItemFromParsingName(&HSTRING::from(native.as_os_str()), None)
                        .context("Windows could not resolve the clip path")?;
                op.DeleteItem(&item, None)
                    .context("Could not queue the clip for recycling")?;
            }
        }
        op.PerformOperations()
            .context("Windows could not move the selection to the Recycle Bin")?;
        ensure!(
            !op.GetAnyOperationsAborted()?.as_bool()
                && paths
                    .iter()
                    .all(|p| !p.exists() && !p.with_extension("echo").exists()),
            "Could not recycle every clip. Check the library and Recycle Bin"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detect_install_roots() {
        assert_eq!(
            game_title(Path::new(r"D:\XboxGames\Flight\Content\game.exe")).as_deref(),
            Some("Flight")
        );
        assert_eq!(game_title(Path::new(r"C:\Windows\explorer.exe")), None);
    }
    #[test]
    fn steam_manifest_uses_title_instead_of_install_directory() {
        let folder = std::env::temp_dir()
            .join(format!("echo-test-{}", std::process::id()))
            .join("steamapps");
        fs::create_dir_all(&folder).unwrap();
        let manifest = folder.join("appmanifest_570.acf");
        fs::write(
            &manifest,
            "\"name\"  \"Dota 2\"\n\"installdir\"  \"dota 2 beta\"",
        )
        .unwrap();
        let detected = game_title(&folder.join(r"common\dota 2 beta\game\bin\win64\dota2.exe"));
        fs::remove_file(manifest).unwrap();
        fs::remove_dir(&folder).unwrap();
        fs::remove_dir(folder.parent().unwrap()).unwrap();
        assert_eq!(detected.as_deref(), Some("Dota 2"));
    }
}

#[test]
#[ignore = "sends a disposable test clip to the Windows Recycle Bin"]
fn recycle_test_clip() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("recycle-test-{}", crate::media::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("Videos/ProjectEcho").join("Echo-test.mp4");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let data = path.with_extension("echo");
    fs::create_dir(&data).unwrap();
    fs::write(&path, b"test").unwrap();
    fs::write(data.join("clip.json"), b"{}").unwrap();
    fs::write(data.join("0.flac"), b"test").unwrap();
    let other = root.join("export.mp4");
    fs::write(&other, b"keep").unwrap();
    wasapi::initialize_sta().ok().unwrap();
    let second = root.join("Echo-second.mp4");
    fs::write(&second, b"test").unwrap();
    let sidecar = second.with_extension("echo");
    fs::create_dir(&sidecar).unwrap();
    fs::write(sidecar.join("clip.json"), b"{}").unwrap();
    recycle(&[path, second]).unwrap();
    unsafe {
        wasapi::deinitialize();
    }
    assert_eq!(fs::read(&other).unwrap(), b"keep");
    fs::remove_file(other).unwrap();
    fs::remove_dir(root.join("Videos/ProjectEcho")).unwrap();
    fs::remove_dir(root.join("Videos")).unwrap();
    fs::remove_dir(root).unwrap();
}
