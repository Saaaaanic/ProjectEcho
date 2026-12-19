# ProjectEcho

ProjectEcho is an instant replay app for Windows 11 built in Rust. It runs in the system tray and keeps the last five minutes of a selected monitor in a rolling disk cache. Press **Ctrl + Shift + F10**, choose how much to keep, and get back to your game while the clip saves in the background.

- Customize the shortcut, monitor, resolution, frame rate, bitrate, and replay window (up to 10 minutes).
- Capture PC audio, microphones, and selected apps on separate tracks.
- Browse clips by game, trim footage, adjust audio levels, and export an MP4.
- Monitor CPU, RAM, committed memory, and cache space from the dashboard.

The desktop interface and replay overlay use Rust, egui and Direct3D 11. FFmpeg handles capture, decoding and export. The windowed editor uses a 960×540 preview at up to 30 FPS. Fullscreen decodes the original frames at the recorded resolution and targets the recorded frame rate. Exports retain the original resolution and frame rate.

## Getting started

You'll need Windows 11 x64 and a Direct3D 11 GPU with supported hardware H.264 encoding.

If you have the Windows ZIP, extract it, run `Install.cmd`, and open **ProjectEcho** from Start. Choose your monitor and audio sources before recording. The entire selected display is captured, including desktop activity outside games.

## Build from source

Use an x64 Windows developer shell with stable Rust, Cargo, and the Windows SDK resource compiler (`rc.exe`) on PATH.

```powershell
./Build.ps1
```

The script builds the app, downloads and verifies FFmpeg, and packages the installer in `dist/ProjectEcho-Windows-x64.zip`.
