; Inno Setup 6 installer script for Inviscid (Per-User, no UAC required).
; Installs into %LOCALAPPDATA%\Programs\Inviscid so in-app self-updates remain writable.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef BinaryPath
  #define BinaryPath "..\target\release\inviscid.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "inviscid-setup"
#endif

[Setup]
AppId={{8E9B7C54-3F4E-4B8F-9A63-5E1B8E4C7D21}
AppName=Inviscid
AppVersion={#AppVersion}
AppVerName=Inviscid {#AppVersion}
AppPublisher=Lysastriel
AppPublisherURL=https://github.com/KiraKiraAyu/Inviscid
AppSupportURL=https://github.com/KiraKiraAyu/Inviscid/issues
AppUpdatesURL=https://github.com/KiraKiraAyu/Inviscid/releases
PrivilegesRequired=lowest
DefaultDirName={autopf}\Inviscid
DisableDirPage=no
DisableProgramGroupPage=yes
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName=Inviscid
UninstallDisplayIcon={app}\inviscid.exe
ChangesAssociations=yes
CloseApplications=yes
#ifdef SetupIconFile
SetupIconFile={#SetupIconFile}
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "associate_md"; Description: "Register .md and .markdown file associations"; GroupDescription: "File associations:"; Flags: unchecked

[Files]
Source: "{#BinaryPath}"; DestDir: "{app}"; DestName: "inviscid.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Inviscid"; Filename: "{app}\inviscid.exe"
Name: "{autodesktop}\Inviscid"; Filename: "{app}\inviscid.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: string; ValueName: "Inviscid.Markdown"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: string; ValueName: "Inviscid.Markdown"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown"; ValueType: string; ValueName: ""; ValueData: "Markdown Document"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Inviscid"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\Application"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Lightweight GPU-accelerated Markdown editor"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\Application"; ValueType: string; ValueName: "ApplicationCompany"; ValueData: "Lysastriel"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\Application"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\inviscid.exe,0"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\inviscid.exe,0"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Inviscid"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\shell\open"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\inviscid.exe"""; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Inviscid.Markdown\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\inviscid.exe"" ""%1"""; Tasks: associate_md

Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Inviscid"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\inviscid.exe,0"
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Inviscid"
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\shell\open"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\inviscid.exe"""
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\inviscid.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\SupportedTypes"; ValueType: string; ValueName: ".md"; ValueData: ""; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Applications\inviscid.exe\SupportedTypes"; ValueType: string; ValueName: ".markdown"; ValueData: ""; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache"; ValueType: none; ValueName: "{app}\inviscid.exe.FriendlyAppName"; Flags: deletevalue
Root: HKCU; Subkey: "Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache"; ValueType: none; ValueName: "{app}\inviscid.exe.ApplicationCompany"; Flags: deletevalue

[Run]
Filename: "{app}\inviscid.exe"; Description: "{cm:LaunchProgram,Inviscid}"; Flags: nowait postinstall skipifsilent
