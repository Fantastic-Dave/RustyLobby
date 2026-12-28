; The Windows setup program. Built with Inno Setup 6.3 or later:
;   iscc /DAppVersion=1.2.3 packaging\windows\setup.iss
; It installs for the current user only, so it never asks for administrator rights.

#ifndef AppVersion
  #error Give the version with /DAppVersion=
#endif
#define Exe "rusty-lobby.exe"
#define Id "FantasticDave.RustyLobby"

[Setup]
; Never change this: Windows knows earlier versions by it.
AppId={{7B0E6C1D-5E0B-4C55-9C1F-3A2D8E64B7F1}
AppName=Rusty Lobby
AppVersion={#AppVersion}
AppVerName=Rusty Lobby {#AppVersion}
AppPublisher=Fantastic-Dave
AppPublisherURL=https://github.com/Fantastic-Dave/RustyLobby
AppUpdatesURL=https://github.com/Fantastic-Dave/RustyLobby/releases
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Rusty Lobby
DisableProgramGroupPage=yes
DisableDirPage=auto
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\{#Exe}
UninstallDisplayName=Rusty Lobby
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; The app itself is asked to close, see below. This is for anything else that holds its files.
CloseApplications=yes
RestartApplications=no
OutputDir=..\..
OutputBaseFilename=RustyLobby-windows-x86_64-setup

[Tasks]
Name: "desktop"; Description: "Put an icon on the desktop"; Flags: unchecked
Name: "autostart"; Description: "Start Rusty Lobby quietly when I sign in to Windows, so messages can notify me"; Flags: unchecked

[Files]
Source: "..\..\target\release\{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\icon.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Rusty Lobby"; Filename: "{app}\{#Exe}"
Name: "{userdesktop}\Rusty Lobby"; Filename: "{app}\{#Exe}"; Tasks: desktop

[Registry]
; Gives notifications the app's own name and picture.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Id}"; ValueType: string; ValueName: "DisplayName"; ValueData: "Rusty Lobby"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Id}"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\icon.png"
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Rusty Lobby"; ValueData: """{app}\{#Exe}"" --background"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#Exe}"; Description: "Open Rusty Lobby"; Flags: nowait postinstall skipifsilent

[Code]
const
  Running = 'Rusty Lobby is still running. Quit it from its icon near the clock, then try again.';

{ Asks a running copy to save and close, wherever it was started from. }
function CloseIt(Exe: String): Boolean;
var Code: Integer;
begin
  Result := Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  ExtractTemporaryFile('{#Exe}');
  if not CloseIt(ExpandConstant('{tmp}\{#Exe}')) then Result := Running;
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  { Unticked in a later run means it should stop. }
  if (Step = ssPostInstall) and not WizardIsTaskSelected('autostart') then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rusty Lobby');
end;

function InitializeUninstall(): Boolean;
begin
  Result := CloseIt(ExpandConstant('{app}\{#Exe}')) or not FileExists(ExpandConstant('{app}\{#Exe}'));
  if not Result then SuppressibleMsgBox(Running, mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var Code: Integer;
begin
  if (Step = usUninstall) and not UninstallSilent then
    if MsgBox('Also delete your sign-ins, settings, plugins and chat logs from this computer?' + #13#10#13#10 + 'Choose No if you may install Rusty Lobby again.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      Exec(ExpandConstant('{app}\{#Exe}'), '--forget', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
