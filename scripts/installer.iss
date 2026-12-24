; The installer. scripts\package.ps1 compiles it and passes Version, Source and Output.
; A test can pass another AppName, which gets its own folder and its own entry in the installed apps.

#ifndef AppName
  #define AppName "ettin"
  ; Updates change the version of this entry, so src\update.rs contains the same ID.
  #define Id "6E0C5B3A-7D0B-4B0E-9C57-2C1F6B0E77A1"
#else
  #define Id AppName
#endif

[Setup]
AppId={{{#Id}}
AppName={#AppName}
AppVersion={#Version}
AppVerName={#AppName} {#Version}
AppPublisher=Vicente Danzmann
AppPublisherURL=https://github.com/iVcente/ettin
DefaultDirName={localappdata}\{#AppName}\app
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
UninstallDisplayIcon={app}\ettin-ui.exe
UninstallDisplayName={#AppName}
AppMutex={#AppName}-dashboard
CloseApplications=no
WizardStyle=modern
SetupIconFile={#SourcePath}\..\assets\icon.ico
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename={#AppName}-{#Version}-setup

[Messages]
ConfirmUninstall=Do you want to remove %1 completely?%n%nThis deletes the programs, all settings, all projects set up in %1 and the whole history of runs. Your real project folders are not touched.
UninstalledAll=%1 was removed from your computer.

[Files]
Source: "{#Source}\ettin.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\ettin-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\OFL.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\ettin-ui.exe"

[Run]
Filename: "{app}\ettin-ui.exe"; Description: "Open {#AppName}"; Flags: nowait postinstall skipifsilent

; Everything is listed by name, so a wrong folder can never take other files with it.
[UninstallDelete]
Type: filesandordirs; Name: "{app}\previous"
Type: filesandordirs; Name: "{app}\download"
Type: files; Name: "{app}\opened"
Type: files; Name: "{app}\ettin.exe"
Type: files; Name: "{app}\ettin-ui.exe"
Type: filesandordirs; Name: "{app}\..\projects"
Type: files; Name: "{app}\..\config.toml"
Type: files; Name: "{app}\..\preferences.toml"
Type: files; Name: "{app}\..\ettin.db"
Type: files; Name: "{app}\..\ettin.db-wal"
Type: files; Name: "{app}\..\ettin.db-shm"
Type: files; Name: "{app}\..\scheduler.log"
Type: files; Name: "{app}\..\scheduler.lock"
Type: dirifempty; Name: "{app}"
Type: dirifempty; Name: "{app}\.."

[Code]
const
  Busy = 'An agent is still working, or the scheduler did not stop. Open the dashboard, wait until no agent is running, and try again.';

{ Runs a command of the installed version, if there is one. Returns False if it fails. }
function RunHidden(Command: String): Boolean;
var
  Program_: String;
  Code: Integer;
begin
  Program_ := ExpandConstant('{app}\ettin.exe');
  Result := not FileExists(Program_);
  if not Result then
    Result := Exec(Program_, '--home "' + ExtractFileDir(ExpandConstant('{app}')) + '" ' + Command, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

{ Ends the scheduler of the installed version. Returns False if an agent is running. }
function MakeWay(): Boolean;
begin
  Result := RunHidden('make-way');
end;

{ Copies one program to Folder. }
procedure Unpack(Name, Folder: String);
begin
  ExtractTemporaryFile(Name);
  if not CopyFile(ExpandConstant('{tmp}\') + Name, AddBackslash(Folder) + Name, False) then
    Log('Could not copy ' + Name + ' to ' + Folder + '.');
end;

{ Only hands out the programs if an update asks for them. The dashboard replaces them itself, }
{ because it can bring the old version back. }
function InitializeSetup(): Boolean;
var
  Folder: String;
begin
  Folder := ExpandConstant('{param:UNPACK}');
  Result := Folder = '';
  if not Result then
  begin
    Unpack('ettin.exe', Folder);
    Unpack('ettin-ui.exe', Folder);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not MakeWay() then
    Result := Busy;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
  begin
    if not MakeWay() then
    begin
      SuppressibleMsgBox(Busy, mbError, MB_OK, IDOK);
      Abort;
    end;
    { The start with Windows and the skills for agents are outside of the folder. }
    if not RunHidden('retire') then
      Log('Could not undo the changes outside of the folder.');
  end;
end;
