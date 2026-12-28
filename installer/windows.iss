; Built by .github/workflows/desktop-release.yml:
;   ISCC.exe /DAppVersion=1.2.3 installer\windows.iss
[Setup]
AppId={{6B0E6C0B-5E0C-4B0B-9C55-3D0B7A0C6F21}
AppName=yt_down
AppVersion={#AppVersion}
AppPublisher=nathanzilgo
AppPublisherURL=https://github.com/nathanzilgo/rust_yt_down_audio
SourceDir=..
OutputDir=dist
OutputBaseFilename=yt_down-windows-setup
DefaultDirName={autopf}\yt_down
UninstallDisplayIcon={app}\yt_down.exe
; Installs for the current user, so no administrator prompt.
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"

[Files]
Source: "target\release\yt_down_desktop.exe"; DestDir: "{app}"; DestName: "yt_down.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\yt_down"; Filename: "{app}\yt_down.exe"
Name: "{autodesktop}\yt_down"; Filename: "{app}\yt_down.exe"; Tasks: desktopicon

[Registry]
; Lets Win+R open the app by typing "yt_down".
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\yt_down.exe"; ValueType: string; ValueData: "{app}\yt_down.exe"; Flags: uninsdeletekey

[Run]
; The winget package pulls in ffmpeg and deno too.
Filename: "{cmd}"; Parameters: "/C winget install --id yt-dlp.yt-dlp -e --source winget || pause"; Description: "Install yt-dlp, ffmpeg and deno (required)"; Flags: postinstall skipifsilent; Check: YtDlpMissing

[Code]
function YtDlpMissing: Boolean;
begin
  Result := FileSearch('yt-dlp.exe', GetEnv('PATH')) = '';
end;
