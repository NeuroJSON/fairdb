{ FairBird - the servers it remembers.

  Each saved connection is a section of connections.ini in the settings folder
  (~/.config/fairbird on Linux): its address, the user to sign in as, and the password only
  when "remember the password" was ticked.  The file is written readable by its owner alone,
  since it can hold a password.

  No LCL here; the unit tests use a file of their own.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbconn;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, IniFiles;

type
  TFbProfile = record
    Name: string;            // what the navigator calls it: 'local', 'neurojson.io', ...
    URL: string;             // http://127.0.0.1:5984
    User: string;
    Password: string;        // '' unless Remember
    Remember: Boolean;
  end;

  TFbProfiles = class
  private
    FItems: array of TFbProfile;
    FFile: string;
    FLast: string;
    function GetCount: Integer;
    function GetItem(i: Integer): TFbProfile;
  public
    constructor Create(const AFile: string = '');
    { Reads the file (nothing happens when it is missing or unreadable). }
    procedure Load;
    { Writes the file, readable by its owner alone. }
    procedure Save;
    { Adds AProfile, or replaces the one of the same name; its password is kept only when it
      is to be remembered. }
    procedure Put(const AProfile: TFbProfile);
    procedure Delete(const AName: string);
    function IndexOf(const AName: string): Integer;
    property Count: Integer read GetCount;
    property Items[i: Integer]: TFbProfile read GetItem; default;
    { The connection used last, to offer first. }
    property Last: string read FLast write FLast;
    property FileName: string read FFile;
  end;

{ The settings file FairBird uses: connections.ini in its settings folder. }
function FbProfilesFile: string;

{ A name for a connection to AURL when the user gave none: its host, and the port when it is
  not the usual 5984. }
function FbProfileNameFor(const AURL: string): string;

{ AURL made into a server address: http:// added when no scheme is given, and no trailing
  slash.  '' when there is nothing usable. }
function FbNormalizeURL(const AURL: string): string;

implementation

{$IFDEF UNIX}
uses
  BaseUnix;
{$ENDIF}

const
  Prefix = 'connection ';

function FbProfilesFile: string;
begin
  Result := IncludeTrailingPathDelimiter(GetAppConfigDir(False)) + 'connections.ini';
end;

function FbNormalizeURL(const AURL: string): string;
begin
  Result := Trim(AURL);
  if Result = '' then Exit;
  if (Pos('://', Result) = 0) then Result := 'http://' + Result;
  while (Result <> '') and (Result[Length(Result)] = '/') do
    SetLength(Result, Length(Result) - 1);
  if (Result = 'http:') or (Result = 'https:') then Result := '';
end;

function FbProfileNameFor(const AURL: string): string;
var
  S: string;
  i: Integer;
begin
  S := FbNormalizeURL(AURL);
  i := Pos('://', S);
  if i > 0 then Delete(S, 1, i + 2);
  i := Pos('/', S);
  if i > 0 then SetLength(S, i - 1);
  i := Pos('@', S);
  if i > 0 then Delete(S, 1, i);
  if Copy(S, Length(S) - 4, 5) = ':5984' then SetLength(S, Length(S) - 5);
  Result := S;
end;

constructor TFbProfiles.Create(const AFile: string);
begin
  inherited Create;
  if AFile = '' then FFile := FbProfilesFile else FFile := AFile;
end;

function TFbProfiles.GetCount: Integer;
begin
  Result := Length(FItems);
end;

function TFbProfiles.GetItem(i: Integer): TFbProfile;
begin
  Result := FItems[i];
end;

function TFbProfiles.IndexOf(const AName: string): Integer;
var
  i: Integer;
begin
  for i := 0 to High(FItems) do
    if SameText(FItems[i].Name, AName) then Exit(i);
  Result := -1;
end;

procedure TFbProfiles.Put(const AProfile: TFbProfile);
var
  i: Integer;
  P: TFbProfile;
begin
  P := AProfile;
  if not P.Remember then P.Password := '';
  i := IndexOf(P.Name);
  if i < 0 then
  begin
    SetLength(FItems, Length(FItems) + 1);
    i := High(FItems);
  end;
  FItems[i] := P;
end;

procedure TFbProfiles.Delete(const AName: string);
var
  i, j: Integer;
begin
  i := IndexOf(AName);
  if i < 0 then Exit;
  for j := i to High(FItems) - 1 do FItems[j] := FItems[j + 1];
  SetLength(FItems, Length(FItems) - 1);
end;

procedure TFbProfiles.Load;
var
  Ini: TIniFile;
  Sections: TStringList;
  i: Integer;
  P: TFbProfile;
begin
  SetLength(FItems, 0);
  if not FileExists(FFile) then Exit;
  Sections := TStringList.Create;
  Ini := nil;
  try
    try
      Ini := TIniFile.Create(FFile);
      Ini.ReadSections(Sections);
      FLast := Ini.ReadString('fairbird', 'last', '');
      for i := 0 to Sections.Count - 1 do
      begin
        if Copy(Sections[i], 1, Length(Prefix)) <> Prefix then Continue;
        P := Default(TFbProfile);
        P.Name := Copy(Sections[i], Length(Prefix) + 1, MaxInt);
        P.URL := Ini.ReadString(Sections[i], 'url', '');
        P.User := Ini.ReadString(Sections[i], 'user', '');
        P.Remember := Ini.ReadBool(Sections[i], 'remember', False);
        if P.Remember then P.Password := Ini.ReadString(Sections[i], 'password', '');
        if (P.Name <> '') and (P.URL <> '') then Put(P);
      end;
    except
      { An unreadable settings file is no saved connections, not a reason not to start. }
      SetLength(FItems, 0);
    end;
  finally
    Ini.Free;
    Sections.Free;
  end;
end;

procedure TFbProfiles.Save;
var
  L: TStringList;
  i: Integer;
begin
  L := TStringList.Create;
  try
    L.Add('; FairBird''s saved connections');
    L.Add('[fairbird]');
    L.Add('last=' + FLast);
    for i := 0 to High(FItems) do
    begin
      L.Add('');
      L.Add('[' + Prefix + FItems[i].Name + ']');
      L.Add('url=' + FItems[i].URL);
      L.Add('user=' + FItems[i].User);
      if FItems[i].Remember then
      begin
        L.Add('remember=1');
        L.Add('password=' + FItems[i].Password);
      end;
    end;
    ForceDirectories(ExtractFilePath(FFile));
    { Made empty and private first, then filled: the password is never in a file others can
      read, not even for a moment. }
    with TFileStream.Create(FFile, fmCreate) do Free;
    {$IFDEF UNIX}
    FpChmod(FFile, &600);
    {$ENDIF}
    L.SaveToFile(FFile);
  finally
    L.Free;
  end;
end;

end.
