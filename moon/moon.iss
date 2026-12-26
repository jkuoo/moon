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
#define AppVersion "1.0.0"

[Setup]
AppId={{E69AD026-3115-4650-BB24-288E3C131839}
AppName=Moon
AppVersion={#AppVersion}
AppVerName=Moon {#AppVersion}
AppPublisher=Moon (private build, based on Zeron)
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
; Moon's engine keeps running after its window closes; StopMoon below ends both.
CloseApplications=no
; As in Zeron's: with it on, Moon and its agents couldn't follow links to folders.
RedirectionGuard=no

[Tasks]
Name: "addtopath"; Description: "Make the moon command available in new terminals"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
Type: filesandordirs; Name: "{app}\beta"

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Moon"; Filename: "{app}\zeron.exe"
Name: "{autodesktop}\Moon"; Filename: "{app}\zeron.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\moon"; ValueType: string; ValueName: ""; ValueData: "URL:Moon"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\moon"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\moon\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\zeron.exe"",0"
Root: HKCU; Subkey: "Software\Classes\moon\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\zeron.exe"" ""%1"""

[Run]
Filename: "{app}\zeron.exe"; Description: "{cm:LaunchProgram,Moon}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\.zeron-update-*"
Type: files; Name: "{app}\.zeron-completing.lock"
Type: files; Name: "{app}\zeron-version"
Type: filesandordirs; Name: "{app}\beta"

[Code]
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
  StopMoon;
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
  begin
    UpdateCliPath(False);
    StopMoon;
  end;
end;
