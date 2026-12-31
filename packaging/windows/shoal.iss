; Build with build.ps1, which supplies AppVersion, StageDir and SetupName.
[Setup]
AppId=app.shoal.player
AppName=Shoal
AppVersion={#AppVersion}
AppPublisher=Shoal contributors
VersionInfoVersion={#NumericVersion}
VersionInfoTextVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Shoal
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\shoal.exe
SetupIconFile=..\..\assets\icons\shoal.ico
OutputDir={#StageDir}
OutputBaseFilename={#SetupName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\shoal.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Shoal"; Filename: "{app}\shoal.exe"
Name: "{userdesktop}\Shoal"; Filename: "{app}\shoal.exe"; Tasks: desktopicon
