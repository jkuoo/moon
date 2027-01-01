; Makes Moon's installer. moon/installer.sh runs it.
;   ISCC /DPackageDir=<folder made by build.sh> /DSourceDir=<Zeron source> /DOutputDir=<folder> moon.iss
; Based on Zeron's dist/windows/zeron.iss (MIT). The AppId, names and links are Moon's own,
; so that it never touches an installed Zeron. The AppId is also in crates/update/src/windows.rs.
#ifndef PackageDir
  #error PackageDir must be defined
#endif
#ifndef SourceDir
  #error SourceDir must be defined
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#define AppVersion "1.4.0"

[Setup]
AppId={{E69AD026-3115-4650-BB24-288E3C131839}
AppName=Moon
AppVersion={#AppVersion}
AppVerName=Moon {#AppVersion}
AppPublisher=Moon
VersionInfoVersion={#AppVersion}
VersionInfoDescription=Moon Setup
PrivilegesRequired=lowest
ChangesEnvironment=yes
DefaultDirName={autopf}\Moon
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=Moon-{#AppVersion}-setup
SetupIconFile={#SourceDir}\dist\windows\zeron.ico
UninstallDisplayIcon={app}\zeron.exe
UninstallDisplayName=Moon
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Automatic updates wait for a natural shutdown. Never use Restart Manager
; to force a running chat, local model or terminal to close.
CloseApplications=no
RestartApplications=no
; As in Zeron's: with it on, Moon and its agents couldn't follow links to folders.
RedirectionGuard=no

[Tasks]
Name: "addtopath"; Description: "Make the moon command available in new terminals"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
Type: filesandordirs; Name: "{app}\beta"; Check: ManualSetup

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Excludes: ".zeron-completing.lock"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Moon"; Filename: "{app}\zeron.exe"
Name: "{autodesktop}\Moon"; Filename: "{app}\zeron.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\moon"; ValueType: string; ValueName: ""; ValueData: "URL:Moon"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\moon"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\moon\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\zeron.exe"",0"
Root: HKCU; Subkey: "Software\Classes\moon\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\zeron.exe"" ""%1"""

[Run]
Filename: "{app}\zeron.exe"; Flags: nowait skipifnotsilent; Check: RestartAfterUpdate
Filename: "{app}\zeron.exe"; Description: "{cm:LaunchProgram,Moon}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\.zeron-update-*"
Type: files; Name: "{app}\.zeron-completing.lock"
Type: files; Name: "{app}\zeron-version"
Type: filesandordirs; Name: "{app}\beta"

[Code]
function ManualSetup: Boolean;
begin
  Result := ExpandConstant('{param:MOONAUTO|0}') <> '1';
end;

// Only a user-requested update should reopen the app after setup succeeds.
function RestartAfterUpdate: Boolean;
begin
  Result := (not ManualSetup) and (ExpandConstant('{param:MOONRESTART|0}') = '1');
end;

// Opening an existing executable for exclusive write fails while it is
// mapped by a running process. OPEN_EXISTING neither creates nor truncates it.
function OpenForUpdate(Name: String; Access, Sharing, Security, Disposition,
  Attributes, Template: LongWord): THandle;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseUpdateHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function CanReplace(Name: String): Boolean;
var
  Handle: THandle;
begin
  Result := True;
  if not FileExists(Name) then exit;
  Handle := OpenForUpdate(Name, $40000000, 0, 0, 3, 128, 0);
  Result := Handle <> THandle(-1);
  if Result then CloseUpdateHandle(Handle);
end;

function MoonIdle(Folder: String): Boolean;
var
  Found: TFindRec;
  Base: String;
begin
  Result := CanReplace(Folder + 'zeron.exe') and CanReplace(Folder + 'bin\moon.exe');
  if not Result then exit;
  Result := False;
  if not FindFirst(Folder + 'beta\*', Found) then exit;
  try
    repeat
      if (Found.Attributes and FILE_ATTRIBUTE_DIRECTORY <> 0) and
         (Found.Name <> '.') and (Found.Name <> '..') then
      begin
        Base := Folder + 'beta\' + Found.Name + '\';
        if not CanReplace(Base + 'engine\zeron.exe') or
           not CanReplace(Base + 'tools\harness-agent.exe') or
           not CanReplace(Base + 'tools\llamactl.exe') then exit;
      end;
    until not FindNext(Found);
    Result := True;
  finally
    FindClose(Found);
  end;
end;

function PrepareAutomaticUpdate: String;
var
  Folder, Installed: String;
  Current, Offered: Int64;
  Attempt: Integer;
begin
  Folder := AddBackslash(ExpandConstant('{app}'));
  Result := 'Moon is no longer installed in this folder.';
  if not RegQueryStringValue(HKCU,
    'Software\Microsoft\Windows\CurrentVersion\Uninstall\{E69AD026-3115-4650-BB24-288E3C131839}_is1',
    'InstallLocation', Installed) then exit;
  if CompareText(Folder, AddBackslash(Installed)) <> 0 then exit;
  Result := 'Moon is still running. The update will be retried later.';
  for Attempt := 1 to 80 do
  begin
    if MoonIdle(Folder) then
    begin
      Result := 'Moon already has this version or a newer one, or the version could not be verified.';
      if not GetPackedVersion(Folder + 'zeron.exe', Current) then exit;
      if not StrToVersion('{#AppVersion}.0', Offered) then exit;
      if ComparePackedVersion(Offered, Current) <= 0 then exit;
      Result := '';
      exit;
    end;
    Sleep(250);
  end;
end;

// Track ownership so uninstall leaves pre-existing PATH entries alone.
procedure UpdateCliPath(Installing: Boolean);
var
  BinDir, UserPath, Mark, Wrapped: String;
  Start: Integer;
begin
  BinDir := ExpandConstant('{app}\bin');
  Mark := 'Software\Moon\Terminal';
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', UserPath) then
  begin
    if RegValueExists(HKCU, 'Environment', 'Path') then exit;
    UserPath := '';
  end;
  Wrapped := ';' + UserPath + ';';
  Start := Pos(';' + LowerCase(BinDir) + ';', LowerCase(Wrapped));
  if Installing then
  begin
    if (Start <> 0) or not WizardIsTaskSelected('addtopath') then exit;
    if (UserPath <> '') and (Copy(UserPath, Length(UserPath), 1) <> ';') then
      UserPath := UserPath + ';';
    if RegWriteExpandStringValue(HKCU, 'Environment', 'Path', UserPath + BinDir) then
      RegWriteStringValue(HKCU, Mark, 'PathAdded', BinDir);
  end
  else
  begin
    if not RegQueryStringValue(HKCU, Mark, 'PathAdded', BinDir) then exit;
    if CompareText(BinDir, ExpandConstant('{app}\bin')) <> 0 then exit;
    if Start > 0 then
    begin
      Delete(Wrapped, Start + 1, Length(BinDir) + 1);
      UserPath := Copy(Wrapped, 2, Length(Wrapped) - 2);
      RegWriteExpandStringValue(HKCU, 'Environment', 'Path', UserPath);
    end;
    RegDeleteValue(HKCU, Mark, 'PathAdded');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then UpdateCliPath(True);
end;

// Ends the programs that run from Moon's own folder, and no others (a Zeron has the same exe name).
procedure StopMoon;
var
  Folder: String;
  Code: Integer;
begin
  Folder := AddBackslash(ExpandConstant('{app}'));
  if not FileExists(Folder + 'zeron.exe') then
    exit;
  StringChangeEx(Folder, '''', '''''', True);
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -ExecutionPolicy Bypass -Command "$f = ''' + Folder + '''; Get-Process zeron,harness-agent,llamactl -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -and $_.Path.StartsWith($f, [StringComparison]::OrdinalIgnoreCase) } | Stop-Process -Force; Start-Sleep -Milliseconds 700"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not ManualSetup then
  begin
    Result := PrepareAutomaticUpdate;
    exit;
  end;
  StopMoon;
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command: String;
begin
  if Step = usUninstall then
  begin
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Moon', Command) then
      if CompareText(Command, ExpandConstant('"{app}\zeron.exe"')) = 0 then
        RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Moon');
    UpdateCliPath(False);
    StopMoon;
  end;
end;
