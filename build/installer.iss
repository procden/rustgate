; Makes RustGate-Setup.exe with Inno Setup 6: iscc /DVersion=0.7.0 build\installer.iss
; Expects RustGate.exe and THIRD-PARTY-LICENSES.txt in the folder dist, and writes the setup there.

#ifndef Version
  #error Give the version with /DVersion=
#endif

[Setup]
; Never change this: it is how Windows knows that a new version belongs to an installed one.
AppId={{B0D6D7E2-3C0E-4C5B-9A55-52B1F0C7A6E4}
AppName=RustGate
AppVersion={#Version}
AppVerName=RustGate {#Version}
AppPublisher=RustGate
AppPublisherURL=https://github.com/procden/rustgate
AppSupportURL=https://github.com/procden/rustgate/issues
AppUpdatesURL=https://github.com/procden/rustgate/releases
VersionInfoVersion={#Version}.0
; For this user only, so nobody needs to be an administrator, also not for updates.
PrivilegesRequired=lowest
DefaultDirName={autopf}\RustGate
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableWelcomePage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=..\crates\app\res\icon.ico
UninstallDisplayIcon={app}\RustGate.exe
UninstallDisplayName=RustGate
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename=RustGate-Setup
; An open RustGate is closed, after asking.
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "Put an icon on the &desktop"; Flags: checkedonce

[Files]
Source: "..\dist\RustGate.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\NOTICE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\RustGate"; Filename: "{app}\RustGate.exe"
Name: "{autodesktop}\RustGate"; Filename: "{app}\RustGate.exe"; Tasks: desktopicon

[Registry]
; Made by the program with its first notification.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\RustGate"; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\RustGate.exe"; Description: "Start RustGate"; Flags: nowait postinstall skipifsilent
; RustGate starts the setup with /UPDATE=1 to update itself, and is opened again.
Filename: "{app}\RustGate.exe"; Flags: nowait; Check: IsUpdate

[Messages]
ConfirmUninstall=Remove RustGate from this computer?%n%nYour vault with all connections stays in %%APPDATA%%\RustGate. Delete that folder yourself if you no longer need it.

[Code]
function IsUpdate: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:UPDATE|0}') = '1');
end;

// RustGate starts the setup when it closes. It may need a moment to end.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  I: Integer;
  F: TFileStream;
begin
  Result := '';
  if not IsUpdate then Exit;
  for I := 1 to 60 do begin
    if not FileExists(ExpandConstant('{app}\RustGate.exe')) then Exit;
    try
      F := TFileStream.Create(ExpandConstant('{app}\RustGate.exe'), fmOpenReadWrite);
      F.Free;
      Exit;
    except
      Sleep(250);
    end;
  end;
end;
