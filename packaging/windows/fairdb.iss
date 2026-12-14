; The Windows installer (Inno Setup 6):
;
;   iscc /DAppVersion=0.1.0 /DSourceDir=..\..\dist\windows /DOutputDir=..\..\dist packaging\windows\fairdb.iss
;
; SourceDir holds fairdb.exe and share\www (Fauxton's files), and fairbird.exe (FairBird, the
; desktop client) when it was built. The server is installed for the current user by default
; (no administrator rights needed), or for all users; its data goes to
; %LOCALAPPDATA%\FairDB\data. Shortcuts start it in a console window, and open Fauxton; an
; option starts it at login. FairBird is a component, chosen by default, beside the server.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\windows"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#define DataDir "{localappdata}\FairDB\data"
#ifexist SourceDir + "\fairbird.exe"
  #define WithFairBird
#endif

[Setup]
AppId={{6E0C3D52-8F4B-4C1E-9A57-2B7D5E1F9C40}
AppName=FairDB
AppVersion={#AppVersion}
AppVerName=FairDB {#AppVersion}
AppPublisher=NeuroJSON project
AppPublisherURL=https://neurojson.org
AppSupportURL=https://github.com/NeuroJSON/fairdb/issues
AppUpdatesURL=https://github.com/NeuroJSON/fairdb/releases
DefaultDirName={autopf}\FairDB
DefaultGroupName=FairDB
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=fairdb-{#AppVersion}-windows-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesEnvironment=yes
UninstallDisplayIcon={app}\fairdb.exe
UsedUserAreasWarning=no

#ifdef WithFairBird
[Types]
Name: "full"; Description: "The server and FairBird, its desktop client"
Name: "server"; Description: "The server only"

[Components]
Name: "server"; Description: "FairDB server"; Types: full server; Flags: fixed
Name: "fairbird"; Description: "FairBird, a desktop client for FairDB and CouchDB"; Types: full
#endif

[Tasks]
Name: "addtopath"; Description: "Add fairdb to the PATH"; Flags: unchecked
Name: "startup"; Description: "Start the FairDB server when I log in"; Flags: unchecked

[Dirs]
Name: "{#DataDir}"; Flags: uninsneveruninstall

[Files]
Source: "{#SourceDir}\fairdb.exe"; DestDir: "{app}"; Flags: ignoreversion
#ifdef WithFairBird
Source: "{#SourceDir}\fairbird.exe"; DestDir: "{app}"; Components: fairbird; Flags: ignoreversion
#endif
Source: "{#SourceDir}\share\www\*"; DestDir: "{app}\share\www"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\fairdb.ini"; DestDir: "{app}"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\NOTICE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\FairDB\FairDB Server"; Filename: "{app}\fairdb.exe"; Parameters: "{code:ServerArgs}"; WorkingDir: "{app}"; Comment: "Runs the server in a console window (close it to stop)"
Name: "{autoprograms}\FairDB\FairDB Web Interface"; Filename: "http://127.0.0.1:5984/_utils/"
Name: "{autoprograms}\FairDB\FairDB Settings"; Filename: "{app}\fairdb.ini"
#ifdef WithFairBird
Name: "{autoprograms}\FairDB\FairBird"; Filename: "{app}\fairbird.exe"; WorkingDir: "{app}"; Components: fairbird; Comment: "Browse and manage FairDB and CouchDB servers"
#endif
Name: "{autoprograms}\FairDB\Uninstall FairDB"; Filename: "{uninstallexe}"
Name: "{userstartup}\FairDB Server"; Filename: "{app}\fairdb.exe"; Parameters: "{code:ServerArgs}"; WorkingDir: "{app}"; Tasks: startup; Flags: runminimized

[Run]
Filename: "{app}\fairdb.exe"; Parameters: "{code:ServerArgs}"; WorkingDir: "{app}"; Description: "Start the FairDB server now"; Flags: nowait postinstall skipifsilent
Filename: "http://127.0.0.1:5984/_utils/"; Description: "Open the web interface (make the first admin under Setup)"; Flags: shellexec nowait postinstall skipifsilent unchecked
#ifdef WithFairBird
Filename: "{app}\fairbird.exe"; Parameters: "--local"; WorkingDir: "{app}"; Description: "Open FairBird"; Components: fairbird; Flags: nowait postinstall skipifsilent unchecked
#endif

[Code]
{ the server's arguments: its settings file and data directory (quoted: paths with spaces) }
function ServerArgs(Param: String): String;
begin
  Result := '--config "' + ExpandConstant('{app}\fairdb.ini') + '" --data "' + ExpandConstant('{#DataDir}') + '"';
end;

const
  UserEnv = 'Environment';
  SystemEnv = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

function EnvRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;

function EnvKey: String;
begin
  if IsAdminInstallMode then Result := SystemEnv else Result := UserEnv;
end;

{ the PATH with one directory added or taken out (compared without case, trailing \ ignored) }
function PathWith(Path, Dir: String; Add: Boolean): String;
var
  Rest, Item: String;
  P: Integer;
begin
  Result := '';
  Rest := Path + ';';
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    Item := Copy(Rest, 1, P - 1);
    Delete(Rest, 1, P);
    if (Item <> '') and (CompareText(RemoveBackslashUnlessRoot(Item), RemoveBackslashUnlessRoot(Dir)) <> 0) then
    begin
      if Result <> '' then Result := Result + ';';
      Result := Result + Item;
    end;
  end;
  if Add then
  begin
    if Result <> '' then Result := Result + ';';
    Result := Result + Dir;
  end;
end;

procedure SetPath(Add: Boolean);
var
  Path: String;
begin
  if not RegQueryStringValue(EnvRoot, EnvKey, 'Path', Path) then Path := '';
  RegWriteExpandStringValue(EnvRoot, EnvKey, 'Path', PathWith(Path, ExpandConstant('{app}'), Add));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then SetPath(True);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then SetPath(False);
end;
