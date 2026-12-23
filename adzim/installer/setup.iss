; One app's own setup, for Inno Setup 6. The same file is in each app's repo; build-windows.ps1 gives it the names below
; (/DTitle=... and so on), so do not compile it by hand.
;
; It never touches AI Suite: its own folder, its own AppId, and a Start menu name of its own when AI Suite has the app too.

#define SuiteKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\{B7D4E2A9-3C61-4F8E-A0D5-1E9C7F42A6B3}_is1"

[Setup]
AppId={{{#Id}}
AppName={#Title}
AppVersion={#Version}
AppVerName={#Title} {#Version}
AppPublisher=AI Suite
AppCopyright=Copyright (C) {#Year} AI Suite
VersionInfoVersion={#NumVersion}
VersionInfoCompany=AI Suite
VersionInfoDescription={#Title} Setup
VersionInfoProductName={#Title}
WizardStyle=modern
DisableWelcomePage=no
WizardImageFile={#BigPictures}
WizardSmallImageFile={#SmallPictures}
SetupIconFile={#Source}\adzim\icon.ico
DefaultDirName={localappdata}\Programs\{#Title}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
UninstallDisplayIcon={app}\adzim\icon.ico
UninstallDisplayName={#Title}
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
InfoBeforeFile={#Requirements}
; an open app is asked to close (it can still ask about unsaved work), never ended by force
CloseApplications=yes
RestartApplications=no

[Messages]
ConfirmUninstall=Remove %1 from this PC?%n%nOnly the program goes. Your projects, your finished files and your settings stay where they are.

[Tasks]
Name: "desktopicon"; Description: "{#Title} on the desktop"; GroupDescription: "Shortcuts:"

[InstallDelete]
; an update: files that only the version before had. Only in a folder this setup made
Type: filesandordirs; Name: "{app}\adzim"; Check: IsOurs
Type: filesandordirs; Name: "{app}\tools"; Check: IsOurs
Type: filesandordirs; Name: "{app}\licenses"; Check: IsOurs

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "{#Tools}\*"; Excludes: "\build.json"; DestDir: "{app}\tools"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "{#ToolLicences}"; DestDir: "{app}\tools"; Flags: ignoreversion

[Icons]
; taken away by the code below, and only while they still open this copy
Name: "{autoprograms}\{code:ShortcutName}"; Filename: "{app}\{#ExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\adzim\icon.ico"; Flags: uninsneveruninstall
Name: "{autodesktop}\{code:ShortcutName}"; Filename: "{app}\{#ExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\adzim\icon.ico"; Flags: uninsneveruninstall; Tasks: desktopicon

[Run]
; through Explorer: what Setup starts itself keeps Setup's RedirectionGuard, and the Agent could not start its Python
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#ExeName}"""; Description: "Open {#Title}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; the program's own folders whole; never {app}, where somebody may have saved a file
Type: filesandordirs; Name: "{app}\adzim"
Type: filesandordirs; Name: "{app}\tools"

[Code]
var
  Shortcut: String;

{ The folder of the same app in AI Suite, or '' }
function InSuite: String;
var
  Dir: String;
begin
  Result := '';
  if not RegQueryStringValue(HKEY_CURRENT_USER, '{#SuiteKey}', 'InstallLocation', Dir) then
    Dir := ExpandConstant('{localappdata}\Programs\AI Suite');
  Dir := AddBackslash(Dir) + '{#Folder}';
  if FileExists(Dir + '\{#ExeName}') then Result := Dir;
end;

{ Another copy is no harm, but nobody should get one without knowing. /alongside=1 answers yes in a silent install }
function InitializeSetup: Boolean;
var
  Before: String;
begin
  Result := True;
  if (InSuite = '') or (ExpandConstant('{param:alongside|0}') = '1')
     or RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{' + '{#Id}' + '}_is1', 'InstallLocation', Before) then exit;
  Result := SuppressibleMsgBox('This PC already has {#Folder} from AI Suite, which also keeps it up to date. You do not need this setup.' + #13#10#13#10 +
    'You can still install a second copy. Both use the same settings and chat, so do not open the two at the same time, and nothing of AI Suite''s copy changes.' + #13#10#13#10 +
    'Install a second copy?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
end;

{ Whether the chosen folder has an earlier install by this setup }
function IsOurs: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\unins000.exe')) and FileExists(ExpandConstant('{app}\{#ExeName}'))
    and not FileExists(ExpandConstant('{app}\AI Suite.exe'));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Dir: String;
begin
  Result := '';
  Dir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  if FileExists(Dir + '\AI Suite.exe') or FileExists(AddBackslash(ExtractFileDir(Dir)) + 'AI Suite.exe') then
    Result := 'This is AI Suite''s own folder. Choose another one: AI Suite installs {#Folder} there by itself.'
  else if not IsOurs and (DirExists(Dir + '\adzim') or DirExists(Dir + '\tools') or DirExists(Dir + '\licenses') or FileExists(Dir + '\{#ExeName}')) then
    Result := 'The folder ' + Dir + ' already has other files with the names {#Title} needs. Choose an empty folder.';
end;

{ What a shortcut opens, or '' }
function TargetOf(const Link: String): String;
var
  Shell, Item: Variant;
begin
  Result := '';
  if FileExists(Link) then
  try
    Shell := CreateOleObject('WScript.Shell');
    Item := Shell.CreateShortcut(Link);
    Result := Item.TargetPath;
  except
  end;
end;

{ The app's name; with "(own setup)" when that name in the Start menu opens another copy, such as AI Suite's }
function ShortcutName(Param: String): String;
var
  Target: String;
begin
  if Shortcut = '' then begin
    Shortcut := GetPreviousData('Shortcut', '');
    if Shortcut = '' then begin
      Shortcut := '{#Title}';
      Target := TargetOf(ExpandConstant('{autoprograms}\{#Title}.lnk'));
      if (Target <> '') and (CompareText(Target, ExpandConstant('{app}\{#ExeName}')) <> 0) then Shortcut := '{#Title} (own setup)';
    end;
  end;
  Result := Shortcut;
end;

procedure RegisterPreviousData(PreviousDataKey: Integer);
begin
  SetPreviousData(PreviousDataKey, 'Shortcut', ShortcutName(''));
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  Claude: String;
begin
  { Claude Code as the apps look for it: where its own installer puts it, or on the PATH }
  if FileExists(ExpandConstant('{%USERPROFILE}\.local\bin\claude.exe')) or (FileSearch('claude.exe', GetEnv('PATH')) <> '') then
    Claude := 'Claude Code: found on this PC'
  else
    Claude := 'Claude Code: not on this PC. Your first Claude sign-in, in the Agent panel, installs it (about 330 MB)';
  Result := 'The Agent:' + NewLine + Space + Claude + NewLine + Space + 'Codex (ChatGPT): comes with {#Title}' + NewLine + NewLine;
  if MemoDirInfo <> '' then Result := Result + MemoDirInfo + NewLine + NewLine;
  if MemoTasksInfo <> '' then Result := Result + MemoTasksInfo;
end;

{ Windows lets nobody open a running program's file for writing }
function AppIsOpen: Boolean;
var
  F: TFileStream;
  Path: String;
begin
  Result := False;
  Path := ExpandConstant('{app}\{#Engine}');
  if not FileExists(Path) then exit;
  try
    F := TFileStream.Create(Path, fmOpenReadWrite);
    F.Free;
  except
    Result := True;
  end;
end;

function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and AppIsOpen do
    Result := SuppressibleMsgBox('{#Title} is open. Save your work and close it, then choose Retry.', mbError, MB_RETRYCANCEL, IDCANCEL) = IDRETRY;
end;

procedure RemoveShortcut(const Link: String);
begin
  if CompareText(TargetOf(Link), ExpandConstant('{app}\{#ExeName}')) = 0 then DeleteFile(Link);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Name: String;
begin
  if Step <> usUninstall then exit;
  Name := GetPreviousData('Shortcut', '{#Title}');
  RemoveShortcut(ExpandConstant('{autoprograms}\') + Name + '.lnk');
  RemoveShortcut(ExpandConstant('{autodesktop}\') + Name + '.lnk');
end;
