[Setup]
AppId={{0AA988BD-2910-4D98-A243-4C03E6898097}
AppName=Mouse Pair Watch
AppVersion=2.0.2
VersionInfoDescription=Mouse Pair Watch installer
DefaultDirName={localappdata}\Programs\Mouse Pair Watch
DefaultGroupName=Mouse Pair Watch
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputDir=..\dist
OutputBaseFilename=mouse-pair-watch-2.0.2-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=connected.ico
UninstallDisplayIcon={app}\MousePairWatch.exe
AppMutex=Local\MousePairWatch.App
CloseApplications=yes
CloseApplicationsFilter=MousePairWatch.exe
RestartApplications=no

[Tasks]
Name: "startup"; Description: "Launch Mouse Pair Watch when I sign in"; Flags: unchecked

[Files]
Source: "..\target\release\MousePairWatch.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
Type: files; Name: "{userstartup}\Mouse Pair Watch.lnk"

[Icons]
Name: "{userprograms}\Mouse Pair Watch"; Filename: "{app}\MousePairWatch.exe"; WorkingDir: "{app}"
Name: "{userstartup}\Mouse Pair Watch"; Filename: "{app}\MousePairWatch.exe"; Parameters: "--startup"; WorkingDir: "{app}"; Tasks: startup

[Run]
Filename: "{app}\MousePairWatch.exe"; Description: "Launch Mouse Pair Watch"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{userstartup}\Mouse Pair Watch.lnk"
