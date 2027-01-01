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
#ifdef AsioEnabled
UsePreviousTasks=no
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

#ifdef AsioEnabled
[CustomMessages]
english.Driver=Download and install ASIO4ALL 2.16 from asio4all.org (optional, requires internet and administrator approval)
russian.Driver=Скачать и установить ASIO4ALL 2.16 с asio4all.org (по желанию, нужен интернет и права администратора)
english.DriverWait=Downloading and verifying ASIO4ALL…
russian.DriverWait=Загрузка и проверка ASIO4ALL…
english.DriverFailed=Shoal is installed. ASIO4ALL could not be installed. Use WASAPI or retry from the audio settings.
russian.DriverFailed=Shoal установлен. Не удалось установить ASIO4ALL. Используйте WASAPI или повторите попытку в настройках звука.
#endif

[Tasks]
#ifdef AsioEnabled
Name: "asio4all"; Description: "{cm:Driver}"; Flags: unchecked; Check: OfferDriver
#endif
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\shoal.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Shoal"; Filename: "{app}\shoal.exe"
Name: "{userdesktop}\Shoal"; Filename: "{app}\shoal.exe"; Tasks: desktopicon

#ifdef AsioEnabled
[Code]
function HasDriver(Root: Integer): Boolean;
var
  Names: TArrayOfString;
  Id: String;
  I: Integer;
begin
  Result := False;
  if RegGetSubkeyNames(Root, 'SOFTWARE\ASIO', Names) then
    for I := 0 to GetArrayLength(Names) - 1 do
      if RegQueryStringValue(Root, 'SOFTWARE\ASIO\' + Names[I], 'CLSID', Id) and (Id <> '') then
      begin
        Result := True;
        Exit;
      end;
end;

function OfferDriver: Boolean;
begin
  Result := not WizardSilent and not HasDriver(HKLM64) and not HasDriver(HKCU64);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Launched: Boolean;
begin
  if CurStep <> ssPostInstall then Exit;
  if not WizardIsTaskSelected('asio4all') or not OfferDriver then Exit;
  WizardForm.StatusLabel.Caption := CustomMessage('DriverWait');
  Launched := Exec(ExpandConstant('{app}\shoal.exe'), '--setup-asio4all',
    ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code);
  if not Launched or ((Code <> 0) and (Code <> 1223)) then
    MsgBox(CustomMessage('DriverFailed'), mbInformation, MB_OK);
end;
#endif
