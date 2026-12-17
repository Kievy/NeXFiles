; NeXFiles installer (Inno Setup 6).
; Build:  iscc /DAppVersion=0.5.7 installer\nexfiles.iss
; Output: dist\NeXFiles-Setup-<versão>.exe

#ifndef AppVersion
  #define AppVersion "0.5.7"
#endif

[Setup]
AppId={{6F1B2C3D-8A47-4E5B-9C21-3E5F11E50001}
AppName=NeXFiles
AppVersion={#AppVersion}
AppVerName=NeXFiles {#AppVersion}
AppPublisher=Kievy
AppPublisherURL=https://github.com/Kievy/NeXFiles
AppSupportURL=https://github.com/Kievy/NeXFiles/issues
AppUpdatesURL=https://github.com/Kievy/NeXFiles/releases
DefaultDirName={autopf}\NeXFiles
DefaultGroupName=NeXFiles
DisableProgramGroupPage=yes
; Install for the current user without admin, or for everyone (asks).
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
LicenseFile=..\LICENSE
SetupIconFile=..\assets\app.ico
UninstallDisplayIcon={app}\NeXFiles.exe
UninstallDisplayName=NeXFiles
OutputDir=..\dist
OutputBaseFilename=NeXFiles-Setup-{#AppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\nexfiles.exe"; DestDir: "{app}"; DestName: "NeXFiles.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\NeXFiles"; Filename: "{app}\NeXFiles.exe"
Name: "{autodesktop}\NeXFiles"; Filename: "{app}\NeXFiles.exe"; Tasks: desktopicon

[UninstallRun]
Filename: "{app}\NeXFiles.exe"; Parameters: "--remove-integration"; Flags: runhidden waituntilterminated skipifdoesntexist

[Run]
Filename: "{app}\NeXFiles.exe"; Description: "{cm:LaunchProgram,NeXFiles}"; Flags: nowait postinstall skipifsilent
; Automatic update (silent, started by the app with /RELAUNCH): reopen it.
Filename: "{app}\NeXFiles.exe"; Flags: nowait runasoriginaluser; Check: ShouldRelaunch

; Settings (%APPDATA%\NeXFiles) and the search index (%LOCALAPPDATA%\NeXFiles)
; are kept on uninstall, so a reinstall picks up where you left off.

[Code]
function ShouldRelaunch: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/RELAUNCH') = 0 then
      Result := True;
end;
