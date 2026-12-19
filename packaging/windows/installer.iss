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
#if Ver >= EncodeVer(6, 7, 0)
; Inno Setup 6.7 turns Windows' RedirectionGuard on for Setup by default, and
; a Setup that didn't ask for admin rights passes it on to the programs it
; starts: the app launched at the end (and restarted after an update), then
; the server it starts and every agent in it, which then can't follow the
; junctions pnpm makes in Gentle Shell's own install (error 448; the launcher
; says "no active Gentle Shell version", #720). It protects an elevated
; Setup from junctions a standard user planted; this one runs as that user
; and writes only where that user already can, so there is nothing to guard.
RedirectionGuard=no
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

; No [InstallDelete] for the Gentle Shell: the previous version's shell\ (replaced
; whole, never merged) and the shell-<X.Y.Z>\ folders in-app updates installed
; are removed by RemoveShellPayloads ([Code], CurStepChanged(ssInstall)),
; which deletes payload-shaped folders only, and the install stops before
; [Files] while an {app}\shell it could not remove is left. PrepareToInstall
; deletes nothing (Setup may still be cancelled after it, and Inno can't roll
; back what [Code] deleted): it only stops what runs from the payloads and
; stops Setup early on an {app}\shell that is not one.
; [InstallDelete] can't check a folder's shape, and {app} may be a folder the
; user picked and shares (DisableDirPage=auto).
; Its logic runs without Windows in packaging/windows/test-installer.py.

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
; and the staging folders interrupted ones left go through RemoveShellPayloads
; ([Code], CurUninstallStepChanged): payload-shaped folders only; every one it
; keeps is logged with the reason.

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
  // separator goes through -match. PowerShell reads the typographic single
  // quotes (U+2018 to U+201B) as quotes too, so each is doubled like the
  // ASCII one.
  Root := ExpandConstant('{app}');
  StringChangeEx(Root, '''', '''''', True);
  StringChangeEx(Root, #8216, #8216#8216, True);
  StringChangeEx(Root, #8217, #8217#8217, True);
  StringChangeEx(Root, #8218, #8218#8218, True);
  StringChangeEx(Root, #8219, #8219#8219, True);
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

// Whether anything (a file, folder, link or junction) is at Path.
function PathExists(Path: string): Boolean;
var
  FindRec: TFindRec;
begin
  Result := FindFirst(Path, FindRec);
  if Result then
    FindClose(FindRec);
end;

// The payload.json packaging/shell/build.sh writes last: a regular file
// naming gentle-pi.
function IsMarker(Path: string): Boolean;
var
  Content: AnsiString;
begin
  Result := IsRealFile(Path) and LoadStringFromFile(Path, Content) and
    (Pos('"gentle-pi"', Content) > 0);
end;

// A Gentle Shell payload (packaging/shell/build.sh), or what a removal cut
// short left of one, by a file only a payload holds: its payload.json marker
// (RemovePayload, and the server's cleanup in crates/pi-rpc/src/embedded.rs
// with the same signal, delete it last), its Node (node\node.exe) or
// gentle-pi's package.json, each a real file in real folders (Windows goes
// through a junction on the way, so a file reached through one is another
// folder's). A node\ or node_modules\gentle-pi\ folder alone is not enough:
// {app} may be a folder the user picked and shares, and its shell\ theirs.
function IsPayload(Dir: string): Boolean;
begin
  Result := IsMarker(Dir + '\payload.json') or
    (IsRealDir(Dir + '\node') and IsRealFile(Dir + '\node\node.exe')) or
    (IsRealDir(Dir + '\node_modules') and IsRealDir(Dir + '\node_modules\gentle-pi') and
      IsRealFile(Dir + '\node_modules\gentle-pi\package.json'));
end;

// Whether Dir holds nothing at all. Not when it can't be listed (access
// denied): then nobody knows, and nothing is deleted on a guess.
function IsEmptyDir(Dir: string): Boolean;
var
  FindRec: TFindRec;
begin
  Result := False;
  if FindFirst(Dir + '\*', FindRec) then
  try
    Result := True;
    repeat
      if (FindRec.Name <> '.') and (FindRec.Name <> '..') then
        Result := False;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
end;

// One of the files the official Node archive for Windows keeps in a
// payload's node\ (packaging/shell/build.sh drops CHANGELOG.md, README.md and
// install_tools.bat).
function IsNodeFileName(Name: string): Boolean;
begin
  Result := (CompareText(Name, 'node.exe') = 0) or (CompareText(Name, 'LICENSE') = 0) or
    (CompareText(Name, 'nodevars.bat') = 0) or (CompareText(Name, 'node_etw_provider.man') = 0) or
    (CompareText(Name, 'npm') = 0) or (CompareText(Name, 'npm.cmd') = 0) or
    (CompareText(Name, 'npm.ps1') = 0) or (CompareText(Name, 'npx') = 0) or
    (CompareText(Name, 'npx.cmd') = 0) or (CompareText(Name, 'npx.ps1') = 0) or
    (CompareText(Name, 'corepack') = 0) or (CompareText(Name, 'corepack.cmd') = 0);
end;

// A package folder: real, with a real package.json.
function IsPackageDir(Path: string): Boolean;
begin
  Result := IsRealDir(Path) and IsRealFile(Path + '\package.json');
end;

// Whether the folder Dir, a payload's Part (node, node\node_modules, engram,
// node_modules; plus two labels that name no real path: node_modules\@ for
// any @scope\ folder, node_modules\.bin for npm's .bin\), holds only what
// that part of a payload holds, each
// real: node\ Node's own files and its node_modules\ (itself only npm\ and
// corepack\), engram\ only engram.exe, node_modules\ only packages (folders
// with a package.json; a package cut short before its package.json keeps the
// whole staging folder), scopes of packages (@name\), .bin\ of files and npm's
// .package-lock.json. Empty counts; a folder it can't list doesn't.
function IsPayloadPart(Dir, Part: string): Boolean;
var
  FindRec: TFindRec;
  Name, Path: string;
begin
  Result := False;
  if FindFirst(Dir + '\*', FindRec) then
  try
    Result := True;
    repeat
      Name := FindRec.Name;
      Path := Dir + '\' + Name;
      if (Name <> '.') and (Name <> '..') then
      begin
        if CompareText(Part, 'node') = 0 then
        begin
          if not ((IsNodeFileName(Name) and IsRealFile(Path)) or
            ((CompareText(Name, 'node_modules') = 0) and IsRealDir(Path) and
              IsPayloadPart(Path, 'node\node_modules'))) then
            Result := False;
        end
        else if CompareText(Part, 'node\node_modules') = 0 then
        begin
          if not (((CompareText(Name, 'npm') = 0) or (CompareText(Name, 'corepack') = 0)) and
            IsRealDir(Path)) then
            Result := False;
        end
        else if CompareText(Part, 'engram') = 0 then
        begin
          if not ((CompareText(Name, 'engram.exe') = 0) and IsRealFile(Path)) then
            Result := False;
        end
        else if CompareText(Part, 'node_modules\@') = 0 then
        begin
          if not IsPackageDir(Path) then
            Result := False;
        end
        else if CompareText(Part, 'node_modules\.bin') = 0 then
        begin
          if not IsRealFile(Path) then
            Result := False;
        end
        else if not (IsPackageDir(Path) or
          ((Copy(Name, 1, 1) = '@') and IsRealDir(Path) and
            IsPayloadPart(Path, 'node_modules\@')) or
          ((CompareText(Name, '.bin') = 0) and IsRealDir(Path) and
            IsPayloadPart(Path, 'node_modules\.bin')) or
          ((CompareText(Name, '.package-lock.json') = 0) and IsRealFile(Path))) then
          Result := False;
      end;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
end;

// What an unpack cut short leaves of a release's shell\: every entry is one
// a payload has at its top (packaging/shell/build.sh), of its kind and real:
// the node\, node_modules\ and engram\ folders, each holding only what a
// payload's does (IsPayloadPart), the package.json, package-lock.json and
// payload.json files. Not when it can't be listed.
function IsPartialPayload(Dir: string): Boolean;
var
  FindRec: TFindRec;
  Name: string;
begin
  Result := False;
  if FindFirst(Dir + '\*', FindRec) then
  try
    Result := True;
    repeat
      Name := FindRec.Name;
      if (Name <> '.') and (Name <> '..') and
        not ((((CompareText(Name, 'node') = 0) or (CompareText(Name, 'node_modules') = 0) or
              (CompareText(Name, 'engram') = 0)) and IsRealDir(Dir + '\' + Name) and
              IsPayloadPart(Dir + '\' + Name, Name)) or
          (((CompareText(Name, 'package.json') = 0) or
            (CompareText(Name, 'package-lock.json') = 0) or
            (CompareText(Name, 'payload.json') = 0)) and IsRealFile(Dir + '\' + Name))) then
        Result := False;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
end;

// What an in-app update unpacks into .shell-staging-<pid>\ (the Windows
// release zip: the app, the server and shell\, in that order;
// crates/app/src/features/app_update/install.rs, staging_beside), even an
// interrupted, empty or half-written one: every entry is one of those, real
// files and a real folder, and that shell\ a payload (IsPayload), empty, or,
// with both programs already unpacked before it, what an unpack cut short
// leaves of one (IsPartialPayload). Anything else in it, or a folder it can't
// list, keeps the folder.
function IsStaging(Dir: string): Boolean;
var
  FindRec: TFindRec;
  Name, Shell: string;
  HasApp, HasServer: Boolean;
begin
  Result := False;
  HasApp := False;
  HasServer := False;
  Shell := '';
  if FindFirst(Dir + '\*', FindRec) then
  try
    Result := True;
    repeat
      Name := FindRec.Name;
      if (Name <> '.') and (Name <> '..') then
      begin
        if (CompareText(Name, 'gentle-shell-gpui.exe') = 0) and IsRealFile(Dir + '\' + Name) then
          HasApp := True
        else if (CompareText(Name, 'gentle-shell-server.exe') = 0) and IsRealFile(Dir + '\' + Name) then
          HasServer := True
        else if (CompareText(Name, 'shell') = 0) and IsRealDir(Dir + '\' + Name) then
          Shell := Dir + '\' + Name
        else
          Result := False;
      end;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  if Result and (Shell <> '') then
    Result := IsPayload(Shell) or IsEmptyDir(Shell) or
      (HasApp and HasServer and IsPartialPayload(Shell));
end;

// Whether Dir holds nothing but its payload.json.
function OnlyMarkerLeft(Dir: string): Boolean;
var
  FindRec: TFindRec;
  Name: string;
begin
  Result := True;
  if FindFirst(Dir + '\*', FindRec) then
  try
    repeat
      Name := FindRec.Name;
      if (Name <> '.') and (Name <> '..') and (CompareText(Name, 'payload.json') <> 0) then
        Result := False;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
end;

// Removes the payload Dir (IsPayload). Its launcher goes first, so whatever
// a removal cut short leaves never starts (crates/pi-rpc/src/embedded.rs
// needs node_modules\gentle-pi\bin\gentle-shell.mjs), only when every folder
// on its way is real: through a junction it would be another folder's file
// (and a payload whose launcher is reached through one doesn't start from
// it once that junction is removed below); then everything but
// payload.json (a link or junction inside is removed, never followed); and
// payload.json and the folder last, only once nothing else is left, so a
// folder a running program kept still carries its marker and the next run
// recognizes it. A launcher that can't be deleted (in use) stops it there,
// with the payload whole: with Node and the marker it would still start,
// the rest of it gone. Returns whether Dir is gone.
function RemovePayload(Dir: string): Boolean;
var
  FindRec: TFindRec;
  Names: TArrayOfString;
  Attrs: TArrayOfString;
  Name, Path, Launcher: string;
  I, N: Integer;
begin
  Launcher := Dir + '\node_modules\gentle-pi\bin\gentle-shell.mjs';
  if IsRealDir(Dir + '\node_modules') and IsRealDir(Dir + '\node_modules\gentle-pi') and
    IsRealDir(Dir + '\node_modules\gentle-pi\bin') then
    if not DeleteFile(Launcher) and FileExists(Launcher) then
    begin
      Result := False;
      Exit;
    end;
  N := 0;
  if FindFirst(Dir + '\*', FindRec) then
  try
    repeat
      Name := FindRec.Name;
      if (Name <> '.') and (Name <> '..') and (CompareText(Name, 'payload.json') <> 0) then
      begin
        SetArrayLength(Names, N + 1);
        SetArrayLength(Attrs, N + 1);
        Names[N] := Name;
        if (FindRec.Attributes and AttrReparsePoint) <> 0 then
        begin
          if (FindRec.Attributes and AttrDirectory) <> 0 then
            Attrs[N] := 'dirlink'
          else
            Attrs[N] := 'link';
        end
        else if (FindRec.Attributes and AttrDirectory) <> 0 then
          Attrs[N] := 'dir'
        else
          Attrs[N] := 'file';
        N := N + 1;
      end;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  for I := 0 to N - 1 do
  begin
    Path := Dir + '\' + Names[I];
    if Attrs[I] = 'dir' then
      DelTree(Path, True, True, True)
    else if Attrs[I] = 'dirlink' then
      RemoveDir(Path)
    else
      DeleteFile(Path);
  end;
  if OnlyMarkerLeft(Dir) then
  begin
    DeleteFile(Dir + '\payload.json');
    RemoveDir(Dir);
  end;
  Result := not PathExists(Dir);
end;

// Removes, from {app} only, the folders the app's Gentle Shell put there:
// shell\ and shell-<X.Y.Z>\ when payload-shaped (IsPayload), and
// .shell-staging-<digits>\ when it holds only what an update unpacks
// (IsStaging). Never a link or junction, a file or any other folder; every
// candidate kept, and every removal cut short, is logged with the reason.
procedure RemoveShellPayloads;
var
  App, Name, Path: string;
  FindRec: TFindRec;
  Doomed: TArrayOfString;
  Staging: TArrayOfString;
  I, N: Integer;
  RealDir: Boolean;
begin
  App := ExpandConstant('{app}');
  N := 0;
  if FindFirst(App + '\*', FindRec) then
  try
    repeat
      Name := FindRec.Name;
      Path := App + '\' + Name;
      RealDir := ((FindRec.Attributes and AttrDirectory) <> 0) and
        ((FindRec.Attributes and AttrReparsePoint) = 0);
      if (CompareText(Name, 'shell') = 0) or IsVersionedShellName(Name) then
      begin
        if not RealDir then
          Log(Path + ': kept, not a folder (a file, link or junction)')
        else if not IsPayload(Path) then
          Log(Path + ': kept, no payload.json, node\node.exe or node_modules\gentle-pi\package.json in it')
        else
        begin
          SetArrayLength(Doomed, N + 1);
          SetArrayLength(Staging, N + 1);
          Doomed[N] := Path;
          Staging[N] := '';
          N := N + 1;
        end;
      end
      else if IsStagingName(Name) then
      begin
        if not RealDir then
          Log(Path + ': kept, not a folder (a file, link or junction)')
        else if not IsStaging(Path) then
          Log(Path + ': kept, it holds something an update does not unpack, a shell\ that is not ' +
            'a payload (nor the start of one, after both programs), or something it can''t list')
        else
        begin
          SetArrayLength(Doomed, N + 1);
          SetArrayLength(Staging, N + 1);
          Doomed[N] := Path;
          Staging[N] := 'staging';
          N := N + 1;
        end;
      end
      else if (CompareText(Copy(Name, 1, 6), 'shell-') = 0) or
        (CompareText(Copy(Name, 1, 15), '.shell-staging-') = 0) then
        Log(Path + ': kept, not named shell-<X.Y.Z> or .shell-staging-<digits>');
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  for I := 0 to N - 1 do
    if Staging[I] = 'staging' then
    begin
      if not DelTree(Doomed[I], True, True, True) then
        Log(Doomed[I] + ': could not be removed (a file in it is in use)');
    end
    else if not RemovePayload(Doomed[I]) then
      Log(Doomed[I] + ': removal cut short (a file in it is in use); its payload.json stays, so the next run removes it');
end;

// Why the install can't go on with the {app}\shell there: one that is not a
// payload (a file, link, junction or someone else's folder) is never removed
// and would get the new shell\ merged into it ([Files]). Empty when there is
// none or it is a payload.
function ForeignShellMessage: String;
var
  Shell: string;
begin
  Result := '';
  Shell := ExpandConstant('{app}\shell');
  if PathExists(Shell) and not (IsRealDir(Shell) and IsPayload(Shell)) then
    Result := Shell + ' is not a Gentle Shell folder this Setup can replace. ' +
      'Move it out of ' + ExpandConstant('{app}') + ' and run Setup again.';
end;

// Why the install can't go on: an {app}\shell left after RemoveShellPayloads
// would get the new shell\ merged into it ([Files]). Empty when none is left.
function ShellLeftMessage: String;
var
  Shell: string;
begin
  Result := ForeignShellMessage;
  Shell := ExpandConstant('{app}\shell');
  if (Result = '') and PathExists(Shell) then
    Result := 'Setup could not remove the previous Gentle Shell agent files in ' + Shell +
      ': a program is still using a file in it. Close the programs started from it ' +
      '(or restart Windows) and run Setup again.';
end;

// Before the install: the server's agents run the Node in shell\ (or
// shell-<X.Y.Z>\), whose files can't be replaced while it runs, so they are
// stopped here. Nothing is deleted yet: the user may still cancel (on the
// in-use page) or Setup fail before ssInstall, and Inno can't restore what
// [Code] deleted, which would leave the installed app without its payload.
// An {app}\shell Setup would never remove stops it on this page, before
// anything changed.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopServer;
  StopShellProcesses;
  Result := ForeignShellMessage;
  if Result <> '' then
    Log(ExpandConstant('{app}\shell') + ': kept, not a folder with payload.json, ' +
      'node\node.exe or node_modules\gentle-pi\package.json in it (or a file, link or junction)');
end;

// Just before the files are installed (where [InstallDelete] would run):
// Setup has closed the app since PrepareToInstall (CloseApplications), so
// whatever it started again is stopped, then the previous payloads are
// removed; shell\ is replaced whole, never merged, or Setup stops.
procedure CurStepChanged(CurStep: TSetupStep);
var
  Message: string;
begin
  if CurStep <> ssInstall then
    exit;
  StopServer;
  StopShellProcesses;
  RemoveShellPayloads;
  Message := ShellLeftMessage;
  if Message <> '' then
  begin
    SuppressibleMsgBox(Message, mbCriticalError, MB_OK, IDOK);
    Abort;
  end;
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
