# ProjectEcho

ProjectEcho is an instant replay app for Windows 11 built in Rust. It runs in the system tray and keeps the last five minutes of a selected monitor in a rolling disk cache. Press **Ctrl + Shift + F10**, choose how much to keep, and get back to your game while the clip saves in the background.

- Customize the shortcut, monitor, resolution, frame rate, bitrate, and replay window (up to 10 minutes).
- Capture PC audio, microphones, and selected apps on separate tracks.
- Browse clips by game, trim footage, adjust audio levels, and export an MP4.
- Monitor CPU, RAM, committed memory, GPU memory and cache space from the dashboard.

The desktop interface and replay overlay use Rust, egui and Direct3D 11. The windowed editor targets 960×540 at up to 30 FPS. Fullscreen reads the original resolution and targets the recorded frame rate.

## Replay storage in 0.7.0

**Settings → Storage → Cache size** defaults to Automatic, including on upgrade. The app budgets for your video bitrate plus 20% headroom, all configured 48 kHz stereo PCM tracks and one extra second for cuts. A ten-minute replay at 50 Mbps with two audio tracks gets about 4.4 GiB. Disk space is used as footage arrives. A pending save can hold up to one more cache budget while recording continues. Saved files use separate space.

Turn off Automatic to enter a custom limit in MiB. A smaller limit or less than 512 MiB of free space can shorten history. The picker updates when the last segment finishes. **All** saves the final available length. For failed saves check **Settings → General → Open log**.

## Native NVIDIA trial

Enable **Settings → Recording → Native NVIDIA recorder** to try the Rust worker on an SDR display connected to an NVIDIA GPU. Changing the engine clears unsaved history. Existing installations keep their previous recorder until you enable the trial. Check the Overview for **Native NVENC**.

- Windows Graphics Capture supplies two GPU surfaces. Direct3D 11 scales and converts to a pool of four NV12 textures registered with the NVIDIA driver. The capture path reads only compressed video back to system memory.
- The tray app and isolated worker both appear as ProjectEcho in Task Manager. The recorder counters combine them. Repeats include static desktop frames. They do not measure game frame drops.
- Native saves encode FLAC sidecars in Rust. For a cut between keyframes, the worker can rebuild just the opening fraction of a second and copy the rest after checking H.264 headers. Windows Media Foundation writes H.264/AAC MP4 files and handles playback and exports. The editor still transfers decoded pixels through system memory.
- The native worker queues up to four seconds of compressed packets with an 8 MiB payload cap. When full, it waits up to three seconds for space. The GPU texture pool stays fixed. The log reports slow writes and encoder calls, scheduler lag and queue pressure.
- Completed segments survive automatic worker retries. Saves that span a restart skip missing time and use background FFmpeg encoding. An interrupted duration picker may need to be reopened. Exiting the app, pausing, or changing the display still clears history.
- Capture retries once before switching to FFmpeg on repeated native failures. See **Settings → General → Open log** for the selected backend and reason. FFmpeg remains bundled for capture on other GPUs, unsupported cuts, legacy media and recovery. No NVIDIA SDK installation is required.

## Measuring a trial

With the installed app recording, hide the library and run the following in PowerShell from the checkout. The script samples process and GPU counters without opening recordings. It stops if the capture worker changes.

```powershell
./Measure-Recorder.ps1 -Seconds 120 -Interval 3 -Csv target/recorder.csv
```

Use a new CSV name on each run. Compare matched monitor, resolution, frame rate, bitrate, audio sources and scene. Collect tray, playback and export runs separately. The script cannot measure game frame pacing or A/V sync.

For the generated NVIDIA integration test, build the release first. It uses a synthetic gradient, test audio and the bundled FFmpeg binary as an independent decoder. It never requests a desktop or microphone stream.

```powershell
cargo test --release --locked
cargo test --release --locked native_replay_join -- --ignored --nocapture
```

## Getting started

Download the [Windows installer](https://github.com/Saaaaanic/ProjectEcho/releases/latest/download/ProjectEcho-Setup.exe) or [portable ZIP](https://github.com/Saaaaanic/ProjectEcho/releases/latest/download/ProjectEcho-Windows-x64.zip). Every successful main build publishes both through GitHub Actions. Exit ProjectEcho before updating. Builds are unsigned.

Save your display in Settings → Recording. Older versions used temporary display numbers, so confirm your monitor once after upgrading. ProjectEcho remembers the Windows device path and waits if the display is offline. Changing ports or drivers may require selecting it again.

You'll need Windows 11 x64 and a Direct3D 11 GPU with supported hardware H.264 encoding.

If you have the Windows ZIP, extract it, run `Install.cmd`, and open **ProjectEcho** from Start. Choose your monitor and audio sources before recording. The entire selected display is captured, including desktop activity outside games.

## Build from source

Use an x64 Windows developer shell with stable Rust, Cargo, and the Windows SDK resource compiler (`rc.exe`) on PATH.

```powershell
./Build.ps1
```

The script builds the app, downloads and verifies FFmpeg, and packages the installer in `dist/ProjectEcho-Windows-x64.zip`.
