{ FairBird - a FairDB server on this computer.

  Runs the fairdb program as a child process: on a data folder of the user's choosing, on
  this machine's loopback address, with the first admin given through FAIRDB_ADMINS.  The
  server writes its address on its first line ("listening on http://127.0.0.1:5984"), which
  is how a port of 0 (any free one) becomes a URL to connect to; what it writes afterwards is
  kept for the log view.

  The program is looked for next to FairBird first (the installers put them side by side),
  then on PATH.

  No LCL here: the unit tests start real servers with it.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbserver;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Process, IniFiles;

type
  TFbLocalServer = class
  private
    FProc: TProcess;
    FURL: string;
    FLog: TStringList;
    FPartial: string;
    FError: string;
    procedure TakeOutput;
  public
    Binary: string;          // '' finds it (FbFindServerBinary)
    DataDir: string;
    Bind: string;            // '127.0.0.1:5984'; port 0 for any free one
    Admin: string;           // 'name:password', or '' for none (admin party on loopback)
    ExtraArgs: TStringArray;
    MaxLogLines: Integer;
    constructor Create;
    destructor Destroy; override;
    { Starts the server and waits up to ATimeoutMs for its address.  False with Error set
      when it could not be started or did not say where it listens. }
    function Start(ATimeoutMs: Integer = 15000): Boolean;
    { Asks it to stop (SIGTERM: it finishes what it is doing and closes its files), waits up
      to ATimeoutMs, and then ends it. }
    procedure Stop(ATimeoutMs: Integer = 10000);
    function Running: Boolean;
    { Reads what it has written since the last call into Log; returns the new lines. }
    function Poll: Integer;
    property URL: string read FURL;
    property Log: TStringList read FLog;
    property Error: string read FError;
  end;

  { How the local server is run, remembered between sessions (settings.ini, [local server]).
    The admin's password is not kept here: the server keeps it, hashed, in its data folder,
    and the "local" saved connection keeps it only when asked to remember it. }
  TFbServerSettings = record
    Binary: string;          // '' finds it
    DataDir: string;
    Port: Integer;           // 0: any free port
    AdminName: string;
  end;

{ The fairdb program: next to this one, then on PATH; '' when there is none. }
function FbFindServerBinary: string;

{ Where a local server keeps its data unless told otherwise: the per-user data folder of the
  desktop (~/.local/share/fairdb/data, ~/Library/Application Support/FairDB/data,
  %LOCALAPPDATA%\FairDB\data -- the last the same folder the Windows installer uses). }
function FbDefaultDataDir: string;

{ Whether the server in ADataDir has an admin already: an [admins] section with a name in
  it in <data>/local.ini, where the server saves the admins made through its config API. }
function FbDataHasAdmin(const ADataDir: string): Boolean;

function FbLoadServerSettings(const AFile: string = ''): TFbServerSettings;
procedure FbSaveServerSettings(const ASettings: TFbServerSettings; const AFile: string = '');

{ Whether AError (a failed Start) says the port is taken: another server is there. }
function FbPortInUse(const AError: string): Boolean;

{ Deletes ADir and everything under it (the tests' and the self-test's data folders). }
procedure FbRemoveTree(const ADir: string);

{ The settings file: settings.ini next to connections.ini. }
function FbSettingsFile: string;

implementation

{$IFDEF UNIX}
uses
  BaseUnix;
{$ENDIF}

function FbFindServerBinary: string;
const
  Name = 'fairdb' {$IFDEF WINDOWS} + '.exe'{$ENDIF};
var
  Here: string;
begin
  Here := ExtractFilePath(ParamStr(0));
  Result := Here + Name;
  if FileExists(Result) then Exit;
  { macOS: FairBird.app/Contents/MacOS, with fairdb installed in /usr/local/bin }
  Result := ExeSearch(Name, GetEnvironmentVariable('PATH'));
  {$IFDEF DARWIN}
  if Result = '' then
    if FileExists('/usr/local/bin/' + Name) then Result := '/usr/local/bin/' + Name;
  {$ENDIF}
end;

function FbDefaultDataDir: string;
var
  Base: string;
begin
  {$IFDEF WINDOWS}
  Base := GetEnvironmentVariable('LOCALAPPDATA');
  if Base = '' then Base := GetUserDir;
  Result := IncludeTrailingPathDelimiter(Base) + 'FairDB' + PathDelim + 'data';
  {$ELSE}
  {$IFDEF DARWIN}
  Result := IncludeTrailingPathDelimiter(GetUserDir) +
    'Library/Application Support/FairDB/data';
  {$ELSE}
  Base := GetEnvironmentVariable('XDG_DATA_HOME');
  if Base = '' then Base := IncludeTrailingPathDelimiter(GetUserDir) + '.local/share';
  Result := IncludeTrailingPathDelimiter(Base) + 'fairdb' + PathDelim + 'data';
  {$ENDIF}
  {$ENDIF}
end;

function FbDataHasAdmin(const ADataDir: string): Boolean;
var
  L: TStringList;
  i: Integer;
  Line: string;
  InAdmins: Boolean;
begin
  Result := False;
  if not FileExists(IncludeTrailingPathDelimiter(ADataDir) + 'local.ini') then Exit;
  L := TStringList.Create;
  try
    try
      L.LoadFromFile(IncludeTrailingPathDelimiter(ADataDir) + 'local.ini');
    except
      Exit;
    end;
    InAdmins := False;
    for i := 0 to L.Count - 1 do
    begin
      Line := Trim(L[i]);
      if (Line = '') or (Line[1] in [';', '#']) then Continue;
      if Line[1] = '[' then InAdmins := SameText(Line, '[admins]')
      else if InAdmins and (Pos('=', Line) > 1) then Exit(True);
    end;
  finally
    L.Free;
  end;
end;

function FbPortInUse(const AError: string): Boolean;
var
  E: string;
begin
  E := LowerCase(AError);
  Result := (Pos('address already in use', E) > 0) or (Pos('addrinuse', E) > 0) or
    (Pos('only one usage of each socket address', E) > 0) or (Pos('os error 98', E) > 0) or
    (Pos('os error 10048', E) > 0) or (Pos('os error 48', E) > 0);
end;

procedure FbRemoveTree(const ADir: string);
var
  R: TSearchRec;
  P: string;
begin
  if ADir = '' then Exit;
  P := IncludeTrailingPathDelimiter(ADir);
  if FindFirst(P + '*', faAnyFile, R) = 0 then
  begin
    repeat
      if (R.Name = '.') or (R.Name = '..') then Continue;
      if (R.Attr and faDirectory) <> 0 then FbRemoveTree(P + R.Name)
      else DeleteFile(P + R.Name);
    until FindNext(R) <> 0;
    FindClose(R);
  end;
  RemoveDir(ADir);
end;

function FbSettingsFile: string;
begin
  Result := IncludeTrailingPathDelimiter(GetAppConfigDir(False)) + 'settings.ini';
end;

function FbLoadServerSettings(const AFile: string): TFbServerSettings;
var
  Ini: TIniFile;
  F: string;
begin
  Result := Default(TFbServerSettings);
  Result.DataDir := FbDefaultDataDir;
  Result.Port := 5984;
  Result.AdminName := 'admin';
  F := AFile;
  if F = '' then F := FbSettingsFile;
  if not FileExists(F) then Exit;
  Ini := nil;
  try
    try
      Ini := TIniFile.Create(F);
      Result.Binary := Ini.ReadString('local server', 'program', '');
      Result.DataDir := Ini.ReadString('local server', 'data', Result.DataDir);
      Result.Port := Ini.ReadInteger('local server', 'port', Result.Port);
      Result.AdminName := Ini.ReadString('local server', 'admin', Result.AdminName);
    except
      { unreadable settings are the defaults }
    end;
  finally
    Ini.Free;
  end;
end;

procedure FbSaveServerSettings(const ASettings: TFbServerSettings; const AFile: string);
var
  Ini: TIniFile;
  F: string;
begin
  F := AFile;
  if F = '' then F := FbSettingsFile;
  ForceDirectories(ExtractFilePath(F));
  Ini := TIniFile.Create(F);
  try
    Ini.WriteString('local server', 'program', ASettings.Binary);
    Ini.WriteString('local server', 'data', ASettings.DataDir);
    Ini.WriteInteger('local server', 'port', ASettings.Port);
    Ini.WriteString('local server', 'admin', ASettings.AdminName);
    Ini.UpdateFile;
  finally
    Ini.Free;
  end;
end;

constructor TFbLocalServer.Create;
begin
  inherited Create;
  FLog := TStringList.Create;
  Bind := '127.0.0.1:5984';
  MaxLogLines := 5000;
end;

destructor TFbLocalServer.Destroy;
begin
  Stop;
  FLog.Free;
  inherited Destroy;
end;

function TFbLocalServer.Running: Boolean;
begin
  Result := (FProc <> nil) and FProc.Running;
end;

procedure TFbLocalServer.TakeOutput;
var
  Buf: array[0..4095] of Char;
  n, i: Integer;
  Line: string;
begin
  if FProc = nil then Exit;
  while FProc.Output.NumBytesAvailable > 0 do
  begin
    n := FProc.Output.Read(Buf, SizeOf(Buf));
    if n <= 0 then Break;
    SetString(Line, PChar(@Buf[0]), n);
    FPartial := FPartial + Line;
  end;
  repeat
    i := Pos(#10, FPartial);
    if i = 0 then Break;
    Line := TrimRight(Copy(FPartial, 1, i - 1));
    Delete(FPartial, 1, i);
    FLog.Add(Line);
    if (FURL = '') and (Pos('http://', Line) > 0) then
    begin
      FURL := Copy(Line, Pos('http://', Line), MaxInt);
      if Pos(' ', FURL) > 0 then SetLength(FURL, Pos(' ', FURL) - 1);
    end;
  until False;
  while FLog.Count > MaxLogLines do FLog.Delete(0);
end;

function TFbLocalServer.Poll: Integer;
var
  Before: Integer;
begin
  Before := FLog.Count;
  TakeOutput;
  Result := FLog.Count - Before;
  if Result < 0 then Result := 0;
end;

function TFbLocalServer.Start(ATimeoutMs: Integer): Boolean;
var
  Deadline: QWord;
  i: Integer;
  Bin: string;
begin
  Result := False;
  FError := '';
  FURL := '';
  FPartial := '';
  if Running then
  begin
    FError := 'the server is already running';
    Exit;
  end;
  FreeAndNil(FProc);
  Bin := Binary;
  if Bin = '' then Bin := FbFindServerBinary;
  if (Bin = '') or not FileExists(Bin) then
  begin
    FError := 'the fairdb program was not found next to FairBird or on PATH';
    Exit;
  end;
  if DataDir = '' then
  begin
    FError := 'no data folder was chosen';
    Exit;
  end;
  ForceDirectories(DataDir);

  FProc := TProcess.Create(nil);
  FProc.Executable := Bin;
  FProc.Parameters.Add('--data');
  FProc.Parameters.Add(DataDir);
  FProc.Parameters.Add('--bind');
  FProc.Parameters.Add(Bind);
  for i := 0 to High(ExtraArgs) do FProc.Parameters.Add(ExtraArgs[i]);
  { The environment as it is, with the admin added or taken away: one inherited from a
    shell that set FAIRDB_ADMINS would otherwise decide who the admin is. }
  for i := 1 to GetEnvironmentVariableCount do
    if Copy(GetEnvironmentString(i), 1, 14) <> 'FAIRDB_ADMINS=' then
      FProc.Environment.Add(GetEnvironmentString(i));
  if Admin <> '' then FProc.Environment.Add('FAIRDB_ADMINS=' + Admin);
  FProc.Options := [poUsePipes, poStderrToOutPut, poNoConsole];
  try
    FProc.Execute;
  except
    on E: Exception do
    begin
      FError := 'could not start ' + Bin + ': ' + E.Message;
      FreeAndNil(FProc);
      Exit;
    end;
  end;

  Deadline := GetTickCount64 + QWord(ATimeoutMs);
  repeat
    TakeOutput;
    if FURL <> '' then Exit(True);
    if not FProc.Running then
    begin
      TakeOutput;
      if FPartial <> '' then FLog.Add(FPartial);
      FError := 'the server stopped as it started';
      if FLog.Count > 0 then FError := FError + ': ' + FLog[FLog.Count - 1];
      Exit;
    end;
    Sleep(20);
  until GetTickCount64 > Deadline;
  FError := 'the server did not say where it listens';
  Self.Stop(2000);
end;

procedure TFbLocalServer.Stop(ATimeoutMs: Integer);
var
  Deadline: QWord;
begin
  if FProc = nil then Exit;
  if FProc.Running then
  begin
    {$IFDEF UNIX}
    { SIGTERM: the server finishes the requests under way and closes its files. }
    FpKill(FProc.ProcessID, 15);
    Deadline := GetTickCount64 + QWord(ATimeoutMs);
    while FProc.Running and (GetTickCount64 < Deadline) do
    begin
      TakeOutput;
      Sleep(20);
    end;
    {$ENDIF}
    if FProc.Running then FProc.Terminate(1);
    FProc.WaitOnExit;
  end;
  TakeOutput;
  FreeAndNil(FProc);
  FURL := '';
end;

end.
