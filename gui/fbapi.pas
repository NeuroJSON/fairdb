{ FairBird - the server's API as paths and parsed answers.

  What the window asks a server for, written down once: how a database or document name goes
  into a path, what a listing's query string looks like, and how an answer becomes the few
  fields a page shows.  The requests themselves are made by fbclient; nothing here waits on
  the network or uses the LCL, so all of it is tested headless.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbapi;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, fpjson;

type
  { What the server says about itself (GET /) and who we are to it (GET /_session). }
  TFbServerInfo = record
    Vendor: string;          // 'FairDB', 'The Apache Software Foundation', ...
    Version: string;
    IsFairDB: Boolean;       // has FairDB's own API (arrays, folders, access levels, ...)
    UserName: string;        // '' when signed in as nobody
    Roles: string;           // comma-separated
    IsAdmin: Boolean;        // '_admin' among the roles
  end;

  { One database's facts (GET /<db>, or a row of POST /_dbs_info). }
  TFbDbInfo = record
    Name: string;
    DocCount: Int64;
    DelCount: Int64;
    FileSize: Int64;         // on disk
    ActiveSize: Int64;       // the live data in it
    UpdateSeq: string;
    Valid: Boolean;          // the answer had what a database answer has
  end;

  { One row of _all_docs. }
  TFbDocRow = record
    Id: string;
    Rev: string;
    Deleted: Boolean;
  end;
  TFbDocRows = array of TFbDocRow;

{ Percent-encodes S for one path segment: everything but A-Z a-z 0-9 - _ . ~ is escaped,
  '/' included, so a database named "a/b" is one segment. }
function FbEncode(const S: string): string;

{ '/<db>' }
function FbDbPath(const ADb: string): string;

{ '/<db>/<id>'.  The slash after _design/ and _local/ stays a slash (the server wants
  /db/_design/name); everything else in the id is encoded. }
function FbDocPath(const ADb, AId: string): string;

{ '/_node/_local/_config/<section>/<key>': one setting, which PUT (a JSON string) sets and
  the server saves in its local.ini; an admin made under section "admins" is saved hashed. }
function FbConfigPath(const ASection, AKey: string): string;

{ S as a JSON string, quotes included. }
function FbJsonString(const S: string): string;

{ A page of _all_docs: ALimit rows from AStartKey (all when ''), the first ASkip skipped.
  APrefix limits the ids to those that start with it (startkey and endkey around it). }
function FbAllDocsPath(const ADb, AStartKey: string; ALimit, ASkip: Integer;
  const APrefix: string = ''): string;

function FbParseServerInfo(ARoot, ASession: TJSONData): TFbServerInfo;
function FbParseDbInfo(AJson: TJSONData): TFbDbInfo;
{ The rows of a POST /_dbs_info answer, in its order; a row the server could not answer for
  (a database deleted meanwhile) comes back with Valid = False and its name. }
function FbParseDbsInfo(AJson: TJSONData): specialize TArray<TFbDbInfo>;
function FbParseAllDocs(AJson: TJSONData; out ATotal: Int64): TFbDocRows;
{ The names in a GET /_all_dbs answer. }
function FbParseNames(AJson: TJSONData): TStringArray;

{ The body of POST /_dbs_info for these names. }
function FbDbsInfoBody(const ANames: array of string): string;

{ 1536 -> '1.5 KiB'. }
function FbFormatBytes(N: Int64): string;
{ 1234567 -> '1,234,567'. }
function FbFormatCount(N: Int64): string;

{ Whether ANAme is a database name CouchDB accepts: a lowercase letter first, then lowercase
  letters, digits and _ $ ( ) + - /.  AWhy says what is wrong otherwise. }
function FbValidDbName(const AName: string; out AWhy: string): Boolean;

implementation

function FbEncode(const S: string): string;
const
  Hex: array[0..15] of Char = '0123456789ABCDEF';
var
  i: Integer;
  C: Char;
begin
  Result := '';
  for i := 1 to Length(S) do
  begin
    C := S[i];
    if C in ['A'..'Z', 'a'..'z', '0'..'9', '-', '_', '.', '~'] then
      Result := Result + C
    else
      Result := Result + '%' + Hex[Ord(C) shr 4] + Hex[Ord(C) and 15];
  end;
end;

function FbDbPath(const ADb: string): string;
begin
  Result := '/' + FbEncode(ADb);
end;

function FbDocPath(const ADb, AId: string): string;
begin
  if Copy(AId, 1, 8) = '_design/' then
    Result := FbDbPath(ADb) + '/_design/' + FbEncode(Copy(AId, 9, MaxInt))
  else if Copy(AId, 1, 7) = '_local/' then
    Result := FbDbPath(ADb) + '/_local/' + FbEncode(Copy(AId, 8, MaxInt))
  else
    Result := FbDbPath(ADb) + '/' + FbEncode(AId);
end;

function FbConfigPath(const ASection, AKey: string): string;
begin
  Result := '/_node/_local/_config/' + FbEncode(ASection) + '/' + FbEncode(AKey);
end;

function FbJsonString(const S: string): string;
begin
  Result := '"' + StringToJSONString(S) + '"';
end;

function FbAllDocsPath(const ADb, AStartKey: string; ALimit, ASkip: Integer;
  const APrefix: string): string;
var
  Q: string;
begin
  Q := 'limit=' + IntToStr(ALimit);
  if ASkip > 0 then Q := Q + '&skip=' + IntToStr(ASkip);
  if AStartKey <> '' then
    Q := Q + '&startkey=' + FbEncode(FbJsonString(AStartKey))
  else if APrefix <> '' then
    Q := Q + '&startkey=' + FbEncode(FbJsonString(APrefix));
  { U+FFF0 sorts after every character a prefix can be followed by, in raw id order. }
  if APrefix <> '' then
    Q := Q + '&endkey=' + FbEncode(FbJsonString(APrefix + #$EF#$BF#$B0));
  Result := FbDbPath(ADb) + '/_all_docs?' + Q;
end;

function Str(AObj: TJSONObject; const AKey: string): string;
var
  D: TJSONData;
begin
  Result := '';
  if AObj = nil then Exit;
  D := AObj.Find(AKey);
  if (D <> nil) and not (D.JSONType in [jtNull, jtObject, jtArray]) then Result := D.AsString
  else if (D <> nil) and (D.JSONType in [jtObject, jtArray]) then Result := D.AsJSON;
end;

function Int(AObj: TJSONObject; const AKey: string): Int64;
var
  D: TJSONData;
begin
  Result := 0;
  if AObj = nil then Exit;
  D := AObj.Find(AKey);
  if (D <> nil) and (D.JSONType = jtNumber) then Result := D.AsInt64;
end;

function Obj(AData: TJSONData; const AKey: string): TJSONObject;
var
  D: TJSONData;
begin
  Result := nil;
  if not (AData is TJSONObject) then Exit;
  D := TJSONObject(AData).Find(AKey);
  if D is TJSONObject then Result := TJSONObject(D);
end;

function FbParseServerInfo(ARoot, ASession: TJSONData): TFbServerInfo;
var
  Vendor, Ctx: TJSONObject;
  Roles: TJSONData;
  i: Integer;
begin
  Result := Default(TFbServerInfo);
  if ARoot is TJSONObject then
  begin
    Result.Version := Str(TJSONObject(ARoot), 'version');
    Vendor := Obj(ARoot, 'vendor');
    Result.Vendor := Str(Vendor, 'name');
    Result.IsFairDB := SameText(Result.Vendor, 'FairDB');
    { FairDB's top-level version is the CouchDB it answers as; its own is the vendor's. }
    if Result.IsFairDB then
    begin
      Result.Vendor := 'FairDB';
      if Str(Vendor, 'version') <> '' then Result.Version := Str(Vendor, 'version');
    end;
  end;
  Ctx := Obj(ASession, 'userCtx');
  if Ctx <> nil then
  begin
    Result.UserName := Str(Ctx, 'name');
    Roles := Ctx.Find('roles');
    if Roles is TJSONArray then
      for i := 0 to TJSONArray(Roles).Count - 1 do
      begin
        if Result.Roles <> '' then Result.Roles := Result.Roles + ', ';
        Result.Roles := Result.Roles + TJSONArray(Roles)[i].AsString;
        if TJSONArray(Roles)[i].AsString = '_admin' then Result.IsAdmin := True;
      end;
  end;
end;

function FbParseDbInfo(AJson: TJSONData): TFbDbInfo;
var
  O, Sizes: TJSONObject;
begin
  Result := Default(TFbDbInfo);
  if not (AJson is TJSONObject) then Exit;
  O := TJSONObject(AJson);
  Result.Name := Str(O, 'db_name');
  Result.Valid := (Result.Name <> '') and (O.Find('doc_count') <> nil);
  Result.DocCount := Int(O, 'doc_count');
  Result.DelCount := Int(O, 'doc_del_count');
  Result.UpdateSeq := Str(O, 'update_seq');
  Sizes := Obj(O, 'sizes');
  Result.FileSize := Int(Sizes, 'file');
  Result.ActiveSize := Int(Sizes, 'active');
end;

function FbParseDbsInfo(AJson: TJSONData): specialize TArray<TFbDbInfo>;
var
  A: TJSONArray;
  Row: TJSONObject;
  i: Integer;
begin
  Result := nil;
  if not (AJson is TJSONArray) then Exit;
  A := TJSONArray(AJson);
  SetLength(Result, A.Count);
  for i := 0 to A.Count - 1 do
  begin
    Result[i] := Default(TFbDbInfo);
    if not (A[i] is TJSONObject) then Continue;
    Row := TJSONObject(A[i]);
    Result[i] := FbParseDbInfo(Obj(Row, 'info'));
    if Result[i].Name = '' then Result[i].Name := Str(Row, 'key');
  end;
end;

function FbParseAllDocs(AJson: TJSONData; out ATotal: Int64): TFbDocRows;
var
  Rows: TJSONData;
  Row, Value: TJSONObject;
  i, n: Integer;
begin
  Result := nil;
  ATotal := 0;
  if not (AJson is TJSONObject) then Exit;
  ATotal := Int(TJSONObject(AJson), 'total_rows');
  Rows := TJSONObject(AJson).Find('rows');
  if not (Rows is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(Rows).Count);
  n := 0;
  for i := 0 to TJSONArray(Rows).Count - 1 do
  begin
    if not (TJSONArray(Rows)[i] is TJSONObject) then Continue;
    Row := TJSONObject(TJSONArray(Rows)[i]);
    { A row for a key asked for that is not there has an error and no id. }
    if Row.Find('id') = nil then Continue;
    Result[n].Id := Str(Row, 'id');
    Value := Obj(Row, 'value');
    Result[n].Rev := Str(Value, 'rev');
    Result[n].Deleted := (Value <> nil) and (Value.Find('deleted') <> nil) and
      (Value.Find('deleted').JSONType = jtBoolean) and Value.Booleans['deleted'];
    Inc(n);
  end;
  SetLength(Result, n);
end;

function FbParseNames(AJson: TJSONData): TStringArray;
var
  i: Integer;
begin
  Result := nil;
  if not (AJson is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(AJson).Count);
  for i := 0 to TJSONArray(AJson).Count - 1 do
    Result[i] := TJSONArray(AJson)[i].AsString;
end;

function FbDbsInfoBody(const ANames: array of string): string;
var
  i: Integer;
begin
  Result := '{"keys":[';
  for i := 0 to High(ANames) do
  begin
    if i > 0 then Result := Result + ',';
    Result := Result + FbJsonString(ANames[i]);
  end;
  Result := Result + ']}';
end;

function FbFormatBytes(N: Int64): string;
const
  Units: array[0..5] of string = ('B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB');
var
  V: Double;
  u: Integer;
begin
  if N < 1024 then Exit(IntToStr(N) + ' B');
  V := N;
  u := 0;
  while (V >= 1024) and (u < High(Units)) do
  begin
    V := V / 1024;
    Inc(u);
  end;
  if V < 10 then Result := FormatFloat('0.0', V) + ' ' + Units[u]
  else Result := FormatFloat('0', V) + ' ' + Units[u];
end;

function FbFormatCount(N: Int64): string;
var
  S: string;
  i, k: Integer;
begin
  S := IntToStr(Abs(N));
  Result := '';
  k := 0;
  for i := Length(S) downto 1 do
  begin
    if (k > 0) and (k mod 3 = 0) then Result := ',' + Result;
    Result := S[i] + Result;
    Inc(k);
  end;
  if N < 0 then Result := '-' + Result;
end;

function FbValidDbName(const AName: string; out AWhy: string): Boolean;
var
  i: Integer;
begin
  AWhy := '';
  if AName = '' then AWhy := 'a database needs a name'
  else if not (AName[1] in ['a'..'z']) then
    AWhy := 'a database name starts with a lowercase letter'
  else
    for i := 2 to Length(AName) do
      if not (AName[i] in ['a'..'z', '0'..'9', '_', '$', '(', ')', '+', '-', '/']) then
      begin
        AWhy := Format('"%s" cannot be in a database name (lowercase letters, digits and ' +
          '_ $ ( ) + - / only)', [AName[i]]);
        Break;
      end;
  Result := AWhy = '';
end;

end.
