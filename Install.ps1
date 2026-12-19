# Run from the extracted ProjectEcho release or the source checkout after building.
$ErrorActionPreference = 'Stop'
$source = $PSScriptRoot
if (Test-Path "$source\target\release\projectecho.exe") {
    $source = Join-Path $source 'target\release'
}
$destination = Join-Path $env:LOCALAPPDATA 'Programs\ProjectEcho'
$files = 'projectecho.exe','ffmpeg.exe','FFmpeg-LICENSE.txt','FFmpeg-source.txt'
foreach ($name in $files) {
    if (!(Test-Path -LiteralPath (Join-Path $source $name))) { throw "Missing $name in $source" }
}
if (Get-Process projectecho -ErrorAction SilentlyContinue) { throw 'Exit ProjectEcho from its tray menu before installing.' }
New-Item -ItemType Directory -Force $destination | Out-Null
foreach ($name in $files) {
    Copy-Item -LiteralPath (Join-Path $source $name) -Destination $destination -Force
}
$programs = [Environment]::GetFolderPath('Programs')
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $programs 'ProjectEcho.lnk'))
$shortcut.TargetPath = Join-Path $destination 'projectecho.exe'
$shortcut.WorkingDirectory = $destination
$shortcut.Save()
Write-Output 'Installed ProjectEcho. Open it from Start to choose your recording settings.'

