#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#define AppExe "MouseReconnect.exe"

[Setup]
AppId={{7D4F926F-61AA-47DC-9203-64A8B6769A63}
AppName=Mouse Reconnect
AppVersion={#AppVersion}
VersionInfoDescription=Mouse Reconnect installer
DefaultDirName={autopf}\Mouse Reconnect
DefaultGroupName=Mouse Reconnect
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputDir=..\dist
OutputBaseFilename=mouse-reconnect-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=mouse.ico
UninstallDisplayIcon={app}\{#AppExe}
CloseApplications=yes
CloseApplicationsFilter={#AppExe}
RestartApplications=no
AppMutex=Local\MouseReconnectTray.App
SetupLogging=yes

[Tasks]
Name: "startup"; Description: "Launch Mouse Reconnect when I sign in to Windows"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\{#AppExe}"; Flags: dontcopy
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{commonprograms}\Mouse Reconnect\Mouse Reconnect"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"
Name: "{commonprograms}\Mouse Reconnect\Uninstall Mouse Reconnect"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\{#AppExe}"; Description: "Launch Mouse Reconnect"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{app}\{#AppExe}"; Parameters: "--quit"; Flags: runhidden; RunOnceId: "CloseMouseReconnect"
Filename: "{app}\{#AppExe}"; Parameters: "--unregister"; Flags: runhidden; RunOnceId: "RemoveMousePermissions"
Filename: "{app}\{#AppExe}"; Parameters: "--clear-startup"; Flags: runhidden; RunOnceId: "RemoveMouseStartup"

[Code]
var
  MousePage: TWizardPage;
  MouseList: TNewListBox;
  MouseHint: TNewStaticText;
  Addresses: TStringList;
  DesktopSid: String;

function ConsumeField(var Line: String): String;
var
  Separator: Integer;
begin
  Separator := Pos('|', Line);
  if Separator = 0 then begin
    Result := Line;
    Line := '';
  end else begin
    Result := Copy(Line, 1, Separator - 1);
    Delete(Line, 1, Separator);
  end;
end;

procedure RefreshMice(Sender: TObject);
var
  Lines: TArrayOfString;
  Output, Row, Address, Name, Status, Previous: String;
  ResultCode, I, ConnectedIndex, SavedIndex: Integer;
begin
  Previous := '';
  if MouseList.ItemIndex > 0 then
    Previous := Addresses[MouseList.ItemIndex];
  Addresses.Clear;
  MouseList.Items.Clear;
  Addresses.Add('-');
  MouseList.Items.Add('Choose later from the tray');
  MouseList.ItemIndex := 0;
  DesktopSid := '';
  ConnectedIndex := -1;
  SavedIndex := -1;
  MouseHint.Caption := 'You can change the selected mouse from the tray after setup.';
  Output := ExpandConstant('{tmp}\paired-mice.txt');
  if not Exec(ExpandConstant('{tmp}\{#AppExe}'), '--list "' + Output + '"',
      ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) then begin
    Log('Paired mouse listing failed. Exit code: ' + IntToStr(ResultCode));
    MouseHint.Caption := 'Windows could not list mice. You can choose one from the tray after setup.';
    exit;
  end;
  if (ResultCode <> 0) or not LoadStringsFromFile(Output, Lines) or (GetArrayLength(Lines) = 0) then begin
    Log('Paired mouse listing failed. Exit code: ' + IntToStr(ResultCode));
    MouseHint.Caption := 'Windows could not list mice. You can choose one from the tray after setup.';
    exit;
  end;
  DesktopSid := Lines[0];
  for I := 1 to GetArrayLength(Lines) - 1 do begin
    Row := Lines[I];
    Address := ConsumeField(Row);
    Name := ConsumeField(Row);
    Status := ConsumeField(Row);
    if (Length(Address) = 12) and (Name <> '') then begin
      Addresses.Add(Address);
      MouseList.Items.Add(Name + '  (' + Address + ')');
      if Row = 'Selected' then SavedIndex := MouseList.Items.Count - 1;
      if Status = 'Connected' then ConnectedIndex := MouseList.Items.Count - 1;
    end;
  end;
  if Previous <> '' then MouseList.ItemIndex := Addresses.IndexOf(Previous);
  if MouseList.ItemIndex <= 0 then begin
    if SavedIndex > 0 then MouseList.ItemIndex := SavedIndex
    else if ConnectedIndex > 0 then MouseList.ItemIndex := ConnectedIndex
    else if Addresses.Count = 2 then MouseList.ItemIndex := 1
    else MouseList.ItemIndex := 0;
  end;
  Log('Paired mouse entries: ' + IntToStr(Addresses.Count - 1));
  if Addresses.Count = 1 then
    MouseHint.Caption := 'Pair a Bluetooth mouse in Windows, then refresh this list or choose it later.';
end;

procedure InitializeWizard;
var
  RefreshButton: TNewButton;
begin
  MousePage := CreateCustomPage(wpWelcome, 'Choose a Bluetooth mouse',
    'Select which paired mouse Ctrl+Alt+M should control.');
  MouseList := TNewListBox.Create(MousePage);
  MouseList.Parent := MousePage.Surface;
  MouseList.Width := MousePage.SurfaceWidth;
  MouseList.Height := ScaleY(117);
  MouseHint := TNewStaticText.Create(MousePage);
  MouseHint.Parent := MousePage.Surface;
  MouseHint.Top := ScaleY(124);
  MouseHint.AutoSize := False;
  MouseHint.WordWrap := True;
  MouseHint.Width := MousePage.SurfaceWidth;
  MouseHint.Height := ScaleY(34);
  RefreshButton := TNewButton.Create(MousePage);
  RefreshButton.Parent := MousePage.Surface;
  RefreshButton.Top := ScaleY(165);
  RefreshButton.Width := ScaleX(90);
  RefreshButton.Height := ScaleY(24);
  RefreshButton.Caption := 'Refresh';
  RefreshButton.OnClick := @RefreshMice;
  Addresses := TStringList.Create;
  ExtractTemporaryFile('{#AppExe}');
  RefreshMice(nil);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Address, Startup, App: String;
  ResultCode: Integer;
begin
  if CurStep <> ssPostInstall then exit;
  App := ExpandConstant('{app}\{#AppExe}');
  Address := '-';
  if MouseList.ItemIndex > 0 then Address := Addresses[MouseList.ItemIndex];
  if Address <> '-' then begin
    if not Exec(App, '--authorize ' + Address + ' ' + DesktopSid,
        ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
      RaiseException('Windows could not authorize the selected mouse.');
  end;
  Startup := 'off';
  if WizardIsTaskSelected('startup') then Startup := 'on';
  if not ExecAsOriginalUser(App, '--configure ' + Address + ' ' + Startup,
      ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    RaiseException('Windows could not save Mouse Reconnect preferences.');
end;


procedure DeinitializeSetup;
begin
  Addresses.Free;
end;

