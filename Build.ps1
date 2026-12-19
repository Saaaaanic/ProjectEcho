# Run in a Windows x64 Rust development shell.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (Test-Path 'target/tools/ms/mingw64/bin/gcc.exe') {
    $env:Path = "$PSScriptRoot\target\tools\ms\mingw64\bin;$env:USERPROFILE\.cargo\bin;$env:Path"
    $env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = 'gcc'
}
cargo build --release --locked
if ($LASTEXITCODE) { throw 'Rust build failed' }
$archive = 'target/tools/ff.zip'
New-Item -ItemType Directory -Force target/tools,dist | Out-Null
if (!(Test-Path $archive)) {
    Invoke-WebRequest 'https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.1-essentials_build.zip' -OutFile $archive
}
if ((Get-FileHash $archive).Hash -ne 'B9BBBB3ACECE000CBEEC994F856649354E52C773807841E78908374B24D658FD') {
    throw 'Unexpected FFmpeg archive. Use the Gyan 9.1 essentials build.'
}
tar.exe -xf $archive -C target/tools
if ($LASTEXITCODE) { throw 'Could not extract FFmpeg' }
$tools = 'target/tools/ffmpeg-9.1-essentials_build'
Copy-Item "$tools/bin/ffmpeg.exe" target/release -Force
Copy-Item "$tools/LICENSE" target/release/FFmpeg-LICENSE.txt -Force
Copy-Item "$tools/README.txt" target/release/FFmpeg-source.txt -Force
Copy-Item Install.cmd,Install.ps1 target/release -Force
$items = 'projectecho.exe','ffmpeg.exe','FFmpeg-LICENSE.txt','FFmpeg-source.txt','Install.cmd','Install.ps1'
$files = $items | ForEach-Object {Join-Path 'target/release' $_}
Compress-Archive -Path $files -DestinationPath dist/ProjectEcho-Windows-x64.zip -Force

