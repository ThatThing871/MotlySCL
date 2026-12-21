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
AppMutex=MotlySCL_Setup_Running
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

[Code]
function HasCmdSwitch(const SwitchName: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), SwitchName) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  LocalDataDir, LegacyRoamingDir, FailedPaths: String;
  ShouldDelete, DeletedOk: Boolean;
begin
  if CurUninstallStep = usUninstall then
  begin
    LocalDataDir := ExpandConstant('{localappdata}\MotlySCL');
    LegacyRoamingDir := ExpandConstant('{userappdata}\MotlySCL\MotlySCL');
    if DirExists(LocalDataDir) or DirExists(LegacyRoamingDir) then
    begin
      ShouldDelete := False;
      if UninstallSilent() then
      begin
        ShouldDelete := HasCmdSwitch('/PURGEDATA');
      end
      else
      begin
        ShouldDelete := MsgBox(
          'Do you also want to delete all local MotlySCL data (settings, login tokens, history, bookmarks, cache, and logs) from:' + #13#10 +
          LocalDataDir + #13#10#13#10 +
          'Choose No to keep your data for future reinstallation.',
          mbConfirmation,
          MB_YESNO or MB_DEFBUTTON2
        ) = IDYES;
      end;

      if ShouldDelete then
      begin
        FailedPaths := '';
        if DirExists(LocalDataDir) then
        begin
          DeletedOk := DelTree(LocalDataDir, True, True, True);
          if DeletedOk then
            Log('Deleted local MotlySCL data directory: ' + LocalDataDir)
          else
          begin
            Log('WARNING: Failed to completely delete local MotlySCL data directory: ' + LocalDataDir);
            FailedPaths := FailedPaths + #13#10 + LocalDataDir;
          end;
        end;
        if DirExists(LegacyRoamingDir) then
        begin
          DeletedOk := DelTree(LegacyRoamingDir, True, True, True);
          if DeletedOk then
          begin
            Log('Deleted legacy MotlySCL roaming directory: ' + LegacyRoamingDir);
            RemoveDir(ExpandConstant('{userappdata}\MotlySCL'));
          end
          else
          begin
            Log('WARNING: Failed to completely delete legacy MotlySCL roaming directory: ' + LegacyRoamingDir);
            FailedPaths := FailedPaths + #13#10 + LegacyRoamingDir;
          end;
        end;

        if (FailedPaths <> '') and (not UninstallSilent()) then
        begin
          MsgBox(
            'Some MotlySCL data files could not be deleted (files may still be open or locked):' + #13#10 +
            FailedPaths + #13#10#13#10 +
            'Please close any running instances and remove the remaining folder(s) manually.',
            mbError,
            MB_OK
          );
        end;
      end;
    end;
  end;
end;
