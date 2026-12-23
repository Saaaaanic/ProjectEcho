[Setup]
AppName=ProjectEcho
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\ProjectEcho
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
OutputDir=dist
OutputBaseFilename=ProjectEcho-Setup
SetupIconFile=assets\echo.ico
UninstallDisplayIcon={app}\projectecho.exe
Compression=lzma2
SolidCompression=yes

[Files]
Source: "target\release\projectecho.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\release\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\release\FFmpeg-*.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\ProjectEcho"; Filename: "{app}\projectecho.exe"
