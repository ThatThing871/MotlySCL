; MotlySCL per-user Windows installer (Inno Setup 6)
; - No Admin/UAC required (PrivilegesRequired=lowest)
; - Installs to %LOCALAPPDATA%\Programs\MotlySCL ({autopf}\MotlySCL)
; - Supports safe in-place overwrite when the user manually runs a newer installer
; - Never registers background auto-updaters or scheduled tasks

#ifndef AppVersion
  #define AppVersion "1.9.0-rc.3"
#endif

#ifndef BinaryPath
  #define BinaryPath "..\..\desktop\target\x86_64-pc-windows-msvc\release\motly-scl.exe"
#endif

#define AppName "MotlySCL"
#define AppPublisher "Motlysuana"
#define AppURL "https://motlysuana.org"
#define AppSupportURL "https://github.com/motly-suana/MotlySCL/issues"
#define AppExeName "motly-scl.exe"

[Setup]
; Fixed AppId ensures subsequent user-initiated installer runs upgrade in place cleanly.
AppId={{B7F4D5A1-6C9E-4B28-9E12-7A3F9B4E2D10}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppSupportURL}
AppUpdatesURL=https://github.com/motly-suana/MotlySCL/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
#if Ver >= 0x06070000
; Strictly per-user installer (PrivilegesRequired=lowest) only writes inside the current user's
; profile (%LOCALAPPDATA%, Start Menu, Desktop). Disable Inno Setup 6.7+ RedirectionGuard so
; users whose Desktop or profile uses a non-elevated NTFS junction or OneDrive redirection do
; not hit IPersistFile::Save failed (0x800701C0 / ERROR_UNTRUSTED_MOUNT_POINT), and so the app
; launched via [Run] postinstall does not inherit RedirectionGuard.
RedirectionGuard=no
#endif
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\desktop\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
CloseApplications=yes
CloseApplicationsFilter={#AppExeName}
RestartApplications=no
Compression=lzma2/normal
SolidCompression=no
WizardStyle=modern
OutputDir=..\..\release-dist
OutputBaseFilename=MotlySCL-Setup-x64

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinaryPath}"; DestDir: "{app}"; DestName: "{#AppExeName}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\desktop\assets\licenses\noto-fonts\LICENSE"; DestDir: "{app}"; DestName: "NOTO-FONTS-LICENSE"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
