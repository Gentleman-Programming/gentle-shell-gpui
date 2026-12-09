; Windows installer for Gentle Shell (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\Gentle Shell, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to gentle-shell-gpui.exe>
;        /DServerExe=<path to gentle-shell-server.exe>
;        /DShellDir=<path to the shell folder packaging/shell/build.sh built>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: gentle-shell-gpui-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif
#ifndef ShellDir
  #error ShellDir is required (/DShellDir=...)
#endif

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
AppId={{EA8317C7-3FC6-4F38-B4D6-C32357A71260}
AppName=Gentle Shell
AppVersion={#AppVersion}
AppVerName=Gentle Shell {#AppVersion}
AppPublisher=Ismael Osuna
AppPublisherURL=https://github.com/Gentleman-Programming/gentle-shell-gpui
AppSupportURL=https://github.com/Gentleman-Programming/gentle-shell-gpui/issues
AppUpdatesURL=https://github.com/Gentleman-Programming/gentle-shell-gpui/releases
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Gentle Shell
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=gentle-shell-gpui-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\gentle-shell-gpui.exe
UninstallDisplayName=Gentle Shell
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running Gentle Shell before replacing it, and start it again after.
CloseApplications=yes
RestartApplications=yes
; `gsd` goes on the user PATH: tell running programs the environment changed.
ChangesEnvironment=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

; No [InstallDelete] for the Gentle Shell: the previous version's shell\ (replaced
; whole, never merged) and the shell-<X.Y.Z>\ folders in-app updates installed
; are removed by RemoveShellPayloads ([Code], CurStepChanged), which deletes
; payload-shaped folders only. [InstallDelete] can't check a folder's shape,
; and {app} may be a folder the user picked and shares (DisableDirPage=auto).

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; The server this machine's agents run in, so they outlive the app. One
; still running is stopped first (a running exe can't be overwritten); its
; sessions come back when the app starts it again.
Source: "{#ServerExe}"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: StopServer
; `gsd`: open Gentle Shell from any terminal folder (see crates/app/src/platform/gsd.rs).
Source: "gsd.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion
; The Gentle Shell the agents run (crates/pi-rpc/src/embedded.rs): Node and
; gentle-pi, beside the exe.
Source: "{#ShellDir}\*"; DestDir: "{app}\shell"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Gentle Shell"; Filename: "{app}\gentle-shell-gpui.exe"
Name: "{autodesktop}\Gentle Shell"; Filename: "{app}\gentle-shell-gpui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\gentle-shell-gpui.exe"; Description: "{cm:LaunchProgram,Gentle Shell}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; The previous exe an in-app update leaves until the next start.
Type: files; Name: "{app}\gentle-shell-gpui.exe.old"
Type: files; Name: "{app}\gentle-shell-server.exe.old"
; The embedded Gentle Shell, the shell-<X.Y.Z>\ folders in-app updates installed
; and a staging folder an interrupted one left go through RemoveShellPayloads
; ([Code], CurUninstallStepChanged): payload-shaped folders only.

[UninstallRun]
Filename: "{app}\gentle-shell-server.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopServer"

[Registry]
; Append {app}\bin to the user PATH once; the uninstaller takes it out again.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin'))

[Code]
const
  AttrDirectory = $10;
  AttrReparsePoint = $400;

procedure StopServer;
var
  Server: string;
  Code: Integer;
begin
  Server := ExpandConstant('{app}\gentle-shell-server.exe');
  if FileExists(Server) then
    Exec(Server, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// Whatever still runs from {app}\shell\ or {app}\shell-<X.Y.Z>\ (a Node the
// server didn't stop, a detached Engram): its files can't be deleted while it
// runs. Hidden, best-effort; then a moment for Windows to release the files.
procedure StopShellProcesses;
var
  Root, Command: string;
  Code: Integer;
begin
  // Only an image under exactly {app}\shell\ or {app}\shell-<X.Y.Z>\ (X.Y.Z
  // digits only, the separator after the folder required): never
  // {app}\shellcheck.exe or {app}\shell-tools\. {app} is compared as plain
  // text (it may hold [ ] or regex characters); only what follows its
  // separator goes through -match.
  Root := ExpandConstant('{app}');
  StringChangeEx(Root, '''', '''''', True);
  Command := '$r = ''' + Root + '''; ' +
    'Get-Process -ErrorAction SilentlyContinue | Where-Object { $p = $_.Path; $p -and ' +
    '$p.StartsWith($r + ''\'', [StringComparison]::OrdinalIgnoreCase) -and ' +
    '$p.Substring($r.Length + 1) -match ''^shell(-[0-9]+\.[0-9]+\.[0-9]+)?\\'' } | ' +
    'Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 1';
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -Command "' + Command + '"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// A folder, not a link or junction to one (DirExists would follow it).
function IsRealDir(Path: string): Boolean;
var
  FindRec: TFindRec;
begin
  Result := False;
  if FindFirst(Path, FindRec) then
  try
    Result := ((FindRec.Attributes and AttrDirectory) <> 0) and
      ((FindRec.Attributes and AttrReparsePoint) = 0);
  finally
    FindClose(FindRec);
  end;
end;

// A regular file, not a folder or a link.
function IsRealFile(Path: string): Boolean;
var
  FindRec: TFindRec;
begin
  Result := False;
  if FindFirst(Path, FindRec) then
  try
    Result := ((FindRec.Attributes and AttrDirectory) = 0) and
      ((FindRec.Attributes and AttrReparsePoint) = 0);
  finally
    FindClose(FindRec);
  end;
end;

// One or more ASCII digits, nothing else.
function IsDigits(S: string): Boolean;
var
  I: Integer;
begin
  Result := Length(S) > 0;
  for I := 1 to Length(S) do
    if (S[I] < '0') or (S[I] > '9') then
      Result := False;
end;

// shell-<X.Y.Z>: three dot-separated digit groups, nothing before or after.
function IsVersionedShellName(Name: string): Boolean;
var
  Rest: string;
  P: Integer;
begin
  Result := False;
  if CompareText(Copy(Name, 1, 6), 'shell-') <> 0 then
    exit;
  Rest := Copy(Name, 7, Length(Name));
  P := Pos('.', Rest);
  if (P = 0) or not IsDigits(Copy(Rest, 1, P - 1)) then
    exit;
  Rest := Copy(Rest, P + 1, Length(Rest));
  P := Pos('.', Rest);
  if (P = 0) or not IsDigits(Copy(Rest, 1, P - 1)) then
    exit;
  Result := IsDigits(Copy(Rest, P + 1, Length(Rest)));
end;

// .shell-staging-<pid>: the folder an in-app update unpacks a release into
// (crates/app/src/features/app_update/install.rs, staging_beside).
function IsStagingName(Name: string): Boolean;
begin
  Result := (CompareText(Copy(Name, 1, 15), '.shell-staging-') = 0) and
    IsDigits(Copy(Name, 16, Length(Name)));
end;

// A Gentle Shell payload (packaging/shell/build.sh): its payload.json marker
// and its Node or gentle-pi (crates/pi-rpc/src/embedded.rs).
function IsPayload(Dir: string): Boolean;
begin
  Result := IsRealFile(Dir + '\payload.json') and
    (IsRealDir(Dir + '\node') or IsRealDir(Dir + '\node_modules\gentle-pi'));
end;

// An unpacked release: the app's exe or a payload-shaped shell\ in it.
function IsStaging(Dir: string): Boolean;
begin
  Result := IsRealFile(Dir + '\gentle-shell-gpui.exe') or IsPayload(Dir + '\shell');
end;

// Removes, from {app} only, the folders the app's Gentle Shell put there:
// shell\ and shell-<X.Y.Z>\ when payload-shaped, and .shell-staging-<pid>\
// when it holds an unpacked release. Never a link or junction, a file, or
// any other folder. A removal that fails is logged; the rest go on.
procedure RemoveShellPayloads;
var
  App, Path: string;
  FindRec: TFindRec;
  Doomed: TArrayOfString;
  I, N: Integer;
begin
  App := ExpandConstant('{app}');
  N := 0;
  if FindFirst(App + '\*', FindRec) then
  try
    repeat
      Path := App + '\' + FindRec.Name;
      if ((FindRec.Attributes and AttrDirectory) <> 0) and
        ((FindRec.Attributes and AttrReparsePoint) = 0) and
        ((((CompareText(FindRec.Name, 'shell') = 0) or IsVersionedShellName(FindRec.Name)) and
          IsPayload(Path)) or
         (IsStagingName(FindRec.Name) and IsStaging(Path))) then
      begin
        SetArrayLength(Doomed, N + 1);
        Doomed[N] := Path;
        N := N + 1;
      end;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  for I := 0 to N - 1 do
  begin
    // The marker first, as the app does: a removal cut short leaves a payload
    // nothing launches.
    DeleteFile(Doomed[I] + '\payload.json');
    if not DelTree(Doomed[I], True, True, True) then
      Log('Could not remove ' + Doomed[I]);
  end;
end;

// Before the install: the server's agents run the Node in shell\ (or
// shell-<X.Y.Z>\), whose files can't be replaced while it runs.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopServer;
  StopShellProcesses;
  Result := '';
end;

// Just before the files are installed (where [InstallDelete] would run): the
// previous payloads go, so shell\ is replaced whole, never merged.
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
    RemoveShellPayloads;
end;

function PathHasEntry(Path, Entry: string): Boolean;
begin
  Result := Pos(';' + Uppercase(Entry) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

function NeedsAddPath(Entry: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    Path := '';
  Result := not PathHasEntry(Path, Entry);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path, Entry: string;
  P: Integer;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  // Before the uninstaller removes {app}: stop what runs from the payloads,
  // then remove them ([UninstallRun] stops the server too, but only after
  // this step).
  StopServer;
  StopShellProcesses;
  RemoveShellPayloads;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    exit;
  Entry := ExpandConstant('{app}\bin');
  Path := ';' + Path + ';';
  P := Pos(';' + Uppercase(Entry) + ';', Uppercase(Path));
  if P = 0 then
    exit;
  Delete(Path, P, Length(Entry) + 1);
  Path := Copy(Path, 2, Length(Path) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
end;
