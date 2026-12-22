; Windows installer for git-tui (Inno Setup 6). Installs for the current user, without admin rights.
;
;   ISCC /DAppVersion=0.1.0 /DBinary=C:\path\to\git-tui.exe installer\git-tui.iss
;
; The setup program is written to dist\ in the repo root unless ISCC gets /O<dir>.

#ifndef AppVersion
  #error Pass the version with /DAppVersion=x.y.z
#endif
#ifndef Binary
  #define Binary "..\target\x86_64-pc-windows-msvc\release\git-tui.exe"
#endif

; File version resources only hold numbers, so drop a pre-release suffix such as -beta.1.
#define NumericVersion Pos("-", AppVersion) > 0 ? Copy(AppVersion, 1, Pos("-", AppVersion) - 1) : AppVersion

[Setup]
; Never change AppId: it is how a newer version finds and upgrades an older one.
AppId={{8F0D5C1E-3B7A-4E52-9C46-D1A27B60E9F3}
AppName=git-tui
AppVersion={#AppVersion}
AppVerName=git-tui {#AppVersion}
AppPublisher=Jacob McCormack
AppPublisherURL=https://github.com/jcub1011/git-tui
AppUpdatesURL=https://github.com/jcub1011/git-tui/releases
VersionInfoVersion={#NumericVersion}
LicenseFile=..\LICENSE
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\git-tui
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesEnvironment=yes
UninstallDisplayIcon={app}\git-tui.exe
OutputDir=..\dist
OutputBaseFilename=git-tui-{#AppVersion}-x64-setup
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Tasks]
Name: "addtopath"; Description: "Add git-tui to PATH (run it as ""git-tui"" or ""git tui"" in any new terminal)"

[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "git-tui.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\git-tui"; Filename: "{app}\git-tui.exe"; WorkingDir: "{%USERPROFILE}"

[Code]
const
  EnvKey = 'Environment';

{ Path without the entries that point to Dir; all other entries are kept as they are. }
function WithoutDir(Path, Dir: string): string;
var
  Rest, Entry: string;
  P: Integer;
  First: Boolean;
begin
  Result := '';
  Rest := Path;
  First := True;
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P = 0 then
      P := Length(Rest) + 1;
    Entry := Copy(Rest, 1, P - 1);
    Delete(Rest, 1, P);
    if CompareText(RemoveBackslashUnlessRoot(Entry), RemoveBackslashUnlessRoot(Dir)) <> 0 then
    begin
      if not First then
        Result := Result + ';';
      Result := Result + Entry;
      First := False;
    end;
  end;
end;

procedure AddToPath(Dir: string);
var
  Path: string;
begin
  { A value that exists but cannot be read must not be overwritten. }
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Path) then
  begin
    if RegValueExists(HKCU, EnvKey, 'Path') then
    begin
      Log('The user PATH could not be read; leaving it alone.');
      Exit;
    end;
    Path := '';
  end;
  Path := WithoutDir(Path, Dir);
  if (Path <> '') and (Path[Length(Path)] <> ';') then
    Path := Path + ';';
  if not RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Path + Dir) then
    SuppressibleMsgBox('git-tui was installed, but could not be added to PATH. Add this folder yourself:' + #13#10 + Dir,
      mbError, MB_OK, IDOK);
end;

procedure RemoveFromPath(Dir: string);
var
  Path, Cleaned: string;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Path) then
    Exit;
  Cleaned := WithoutDir(Path, Dir);
  if Cleaned <> Path then
    RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Cleaned);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep <> ssPostInstall then
    Exit;
  if WizardIsTaskSelected('addtopath') then
    AddToPath(ExpandConstant('{app}'));
  if FileSearch('git.exe', GetEnv('PATH')) = '' then
    SuppressibleMsgBox('Git was not found on PATH. git-tui needs it to start.' + #13#10#13#10 +
      'Install Git from https://git-scm.com, then open a new terminal.', mbInformation, MB_OK, IDOK);
end;

{ Settings in %APPDATA%\git-tui are kept on purpose. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromPath(ExpandConstant('{app}'));
end;
