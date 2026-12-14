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
  Classes, SysUtils, fpjson, jsonparser;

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

  { A folder listing (FairDB's GET /<db>/_tree/<folder>/). }
  TFbFolder = record
    Name: string;            // 'sub-01'
    Path: string;            // 'study1/sub-01/'
    Docs: Int64;             // documents under it, at any depth (-1 when not counted)
  end;
  TFbFolders = array of TFbFolder;

  { One revision of a document's history (?revs_info=true). }
  TFbRevInfo = record
    Rev: string;
    Status: string;          // available, missing, deleted
  end;
  TFbRevInfos = array of TFbRevInfo;

  { One attachment, from a document's _attachments. }
  TFbAttachment = record
    Name: string;
    ContentType: string;
    Length: Int64;
    Digest: string;
    RevPos: Integer;
  end;
  TFbAttachments = array of TFbAttachment;

  { A line of a diff: ' ' same, '-' only in the old text, '+' only in the new. }
  TFbDiffLine = record
    Kind: Char;
    Text: string;
  end;
  TFbDiff = array of TFbDiffLine;

  { A design document and the views in it. }
  TFbDesignDoc = record
    Id: string;              // '_design/stats'
    Views: TStringArray;     // their names
    Language: string;
  end;
  TFbDesignDocs = array of TFbDesignDoc;

  { A database's access (FairDB's GET /<db>/_access); names and roles as comma lists. }
  TFbAccess = record
    Level: string;           // public, readers, members, admin_only, open
    ReadNames, ReadRoles: string;
    WriteNames, WriteRoles: string;
    AdminNames, AdminRoles: string;
    Stats: string;           // who sees the usage counts: readers, public, admins
  end;

  { One change of a _changes feed. }
  TFbChange = record
    Seq, Id, Rev: string;
    Deleted: Boolean;
  end;
  TFbChanges = array of TFbChange;

  { What a query answered, made into rows and columns for a grid. }
  TFbTable = record
    Columns: TStringArray;
    Rows: array of TStringArray;
    Ids: TStringArray;       // each row's document id, '' when it has none
  end;

{ Percent-encodes S for one path segment: everything but A-Z a-z 0-9 - _ . ~ is escaped,
  '/' included, so a database named "a/b" is one segment. }
function FbEncode(const S: string): string;

{ FbEncode undone: %XX back to the byte. }
function FbDecode(const S: string): string;

{ '/<db>' }
function FbDbPath(const ADb: string): string;

{ '/<db>/<id>'.  The slash after _design/ and _local/ stays a slash (the server wants
  /db/_design/name); everything else in the id is encoded. }
function FbDocPath(const ADb, AId: string): string;

{ '/_node/_local/_config/<section>/<key>': one setting, which PUT (a JSON string) sets and
  the server saves in its local.ini; an admin made under section "admins" is saved hashed. }
function FbConfigPath(const ASection, AKey: string): string;

{ '/<db>/<doc>/<name>': an attachment; the '/' in its name stay slashes (a folder of
  attachments), everything else is encoded. }
function FbAttachmentPath(const ADb, AId, AName: string): string;

{ '/<db>/_tree/<folder>' with each segment encoded; AFolder ends in '/' for a listing. }
function FbTreePath(const ADb, AFolder: string): string;

{ A content type for a file, by its extension; application/octet-stream when unknown. }
function FbGuessType(const AFileName: string): string;

{ The folders of a _tree listing (its documents are not needed by the navigator). }
function FbParseFolders(AJson: TJSONData): TFbFolders;
function FbParseRevsInfo(ADoc: TJSONData): TFbRevInfos;
{ The revisions in a document's _conflicts (?conflicts=true). }
function FbParseConflicts(ADoc: TJSONData): TStringArray;
function FbParseAttachments(ADoc: TJSONData): TFbAttachments;

{ The lines that differ between AOld and ANew (a longest-common-subsequence diff).  Texts
  over AMaxLines lines each are compared as wholes: one '-' block and one '+' block. }
function FbDiffLines(AOld, ANew: TStrings; AMaxLines: Integer = 4000): TFbDiff;

{ The design documents of an _all_docs answer asked with include_docs (startkey "_design/",
  endkey "_design0"). }
function FbParseDesignDocs(AJson: TJSONData): TFbDesignDocs;

{ '/<db>/_all_docs?...' for the design documents, with their bodies. }
function FbDesignDocsPath(const ADb: string): string;

{ A query's answer as a table: _find's and _aggregate's "docs", a view's "rows" (id, key,
  value), _search's "rows".  The columns of documents are their keys, in the order first
  met over the first 200, at most AMaxColumns of them (_id first). }
function FbTable(AJson: TJSONData; AMaxColumns: Integer = 12): TFbTable;

{ The table as CSV (RFC 4180: quoted when needed, doubled quotes, CRLF lines). }
function FbTableCsv(const ATable: TFbTable): string;

{ A cell's text for a JSON value: strings as they are, everything else as JSON. }
function FbCellText(AValue: TJSONData): string;

function FbParseAccess(AJson: TJSONData): TFbAccess;
{ The body of PUT /<db>/_access for A (the admins are left as they are). }
function FbAccessBody(const A: TFbAccess): string;
{ 'ann, bob' -> a JSON array of the names. }
function FbNamesArray(const AList: string): TJSONArray;

function FbParseChanges(AJson: TJSONData; out ALastSeq: string): TFbChanges;

{ A usage answer's totals and its top documents as tables; ADays and AValues get one value
  of AMetric per day, oldest first. }
function FbUsageTotals(AJson: TJSONData): TFbTable;
function FbUsageTop(AJson: TJSONData): TFbTable;
procedure FbUsageDaily(AJson: TJSONData; const AMetric: string; ADays: TStrings;
  out AValues: specialize TArray<Int64>);
{ The documents of a _sizes answer as a table. }
function FbSizesTable(AJson: TJSONData): TFbTable;
{ /_node/_local/_config as a table of section, key, value. }
function FbConfigTable(AJson: TJSONData): TFbTable;
{ The users of an _all_docs answer of _users (with include_docs): name, roles. }
function FbUsersTable(AJson: TJSONData): TFbTable;
{ A _users document for a new user, or one whose password or roles change. }
function FbUserDoc(const AName, APassword, ARoles: string; const ARev: string = ''): string;
{ A _replicator document. }
function FbReplicationDoc(const ASource, ATarget: string; AContinuous, ACreateTarget: Boolean;
  const ASelector: string = ''): string;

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

function FbDecode(const S: string): string;
var
  i: Integer;
begin
  Result := '';
  i := 1;
  while i <= Length(S) do
  begin
    if (S[i] = '%') and (i + 2 <= Length(S)) then
    begin
      Result := Result + Chr(StrToIntDef('$' + Copy(S, i + 1, 2), Ord('?')));
      Inc(i, 3);
    end
    else
    begin
      Result := Result + S[i];
      Inc(i);
    end;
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

function FbAttachmentPath(const ADb, AId, AName: string): string;
var
  Parts: TStringArray;
  i: Integer;
begin
  Result := FbDocPath(ADb, AId);
  Parts := AName.Split(['/']);
  for i := 0 to High(Parts) do Result := Result + '/' + FbEncode(Parts[i]);
end;

function FbTreePath(const ADb, AFolder: string): string;
var
  Parts: TStringArray;
  i: Integer;
begin
  Result := FbDbPath(ADb) + '/_tree/';
  if AFolder = '' then Exit;
  Parts := AFolder.Split(['/']);
  for i := 0 to High(Parts) do
  begin
    if (i = High(Parts)) and (Parts[i] = '') then Break;
    Result := Result + FbEncode(Parts[i]);
    if i < High(Parts) then Result := Result + '/';
  end;
end;

function FbGuessType(const AFileName: string): string;
var
  E: string;
begin
  E := LowerCase(ExtractFileExt(AFileName));
  if (E = '.gz') and (LowerCase(ExtractFileExt(ChangeFileExt(AFileName, ''))) = '.nii') then
    Exit('application/gzip');
  case E of
    '.json', '.jnii', '.jmsh', '.jdt', '.jdat': Result := 'application/json';
    '.bjd', '.bnii', '.bmsh', '.jdb', '.bjdata': Result := 'application/bjdata';
    '.txt', '.log', '.md', '.tsv', '.csv', '.m', '.py', '.c', '.h', '.ini', '.yml', '.yaml':
      if E = '.csv' then Result := 'text/csv'
      else if E = '.tsv' then Result := 'text/tab-separated-values'
      else if E = '.md' then Result := 'text/markdown'
      else Result := 'text/plain';
    '.html', '.htm': Result := 'text/html';
    '.xml': Result := 'application/xml';
    '.png': Result := 'image/png';
    '.jpg', '.jpeg': Result := 'image/jpeg';
    '.gif': Result := 'image/gif';
    '.svg': Result := 'image/svg+xml';
    '.webp': Result := 'image/webp';
    '.bmp': Result := 'image/bmp';
    '.tif', '.tiff': Result := 'image/tiff';
    '.pdf': Result := 'application/pdf';
    '.zip': Result := 'application/zip';
    '.gz': Result := 'application/gzip';
    '.nii': Result := 'application/octet-stream';
    '.mat', '.h5', '.hdf5', '.nc': Result := 'application/octet-stream';
    else
      Result := 'application/octet-stream';
  end;
end;

function FbParseFolders(AJson: TJSONData): TFbFolders;
var
  A: TJSONData;
  O: TJSONObject;
  i, n: Integer;
begin
  Result := nil;
  if not (AJson is TJSONObject) then Exit;
  A := TJSONObject(AJson).Find('folders');
  if not (A is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(A).Count);
  n := 0;
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if not (TJSONArray(A)[i] is TJSONObject) then Continue;
    O := TJSONObject(TJSONArray(A)[i]);
    Result[n].Name := Str(O, 'name');
    Result[n].Path := Str(O, 'path');
    if O.Find('docs') <> nil then Result[n].Docs := Int(O, 'docs') else Result[n].Docs := -1;
    Inc(n);
  end;
  SetLength(Result, n);
end;

function FbParseRevsInfo(ADoc: TJSONData): TFbRevInfos;
var
  A: TJSONData;
  i: Integer;
begin
  Result := nil;
  if not (ADoc is TJSONObject) then Exit;
  A := TJSONObject(ADoc).Find('_revs_info');
  if not (A is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(A).Count);
  for i := 0 to TJSONArray(A).Count - 1 do
    if TJSONArray(A)[i] is TJSONObject then
    begin
      Result[i].Rev := Str(TJSONObject(TJSONArray(A)[i]), 'rev');
      Result[i].Status := Str(TJSONObject(TJSONArray(A)[i]), 'status');
    end;
end;

function FbParseConflicts(ADoc: TJSONData): TStringArray;
var
  A: TJSONData;
begin
  Result := nil;
  if not (ADoc is TJSONObject) then Exit;
  A := TJSONObject(ADoc).Find('_conflicts');
  Result := FbParseNames(A);
end;

function FbParseAttachments(ADoc: TJSONData): TFbAttachments;
var
  A: TJSONObject;
  O: TJSONObject;
  i: Integer;
begin
  Result := nil;
  A := Obj(ADoc, '_attachments');
  if A = nil then Exit;
  SetLength(Result, A.Count);
  for i := 0 to A.Count - 1 do
  begin
    Result[i].Name := A.Names[i];
    if A.Items[i] is TJSONObject then
    begin
      O := TJSONObject(A.Items[i]);
      Result[i].ContentType := Str(O, 'content_type');
      Result[i].Length := Int(O, 'length');
      Result[i].Digest := Str(O, 'digest');
      Result[i].RevPos := Int(O, 'revpos');
    end;
  end;
end;

function FbDiffLines(AOld, ANew: TStrings; AMaxLines: Integer): TFbDiff;
var
  n, m, i, j, k: Integer;
  L: array of array of Integer;

  procedure Add(AKind: Char; const AText: string);
  begin
    Result[k].Kind := AKind;
    Result[k].Text := AText;
    Inc(k);
  end;

begin
  Result := nil;
  n := AOld.Count;
  m := ANew.Count;
  SetLength(Result, n + m);
  k := 0;
  if (n > AMaxLines) or (m > AMaxLines) then
  begin
    for i := 0 to n - 1 do Add('-', AOld[i]);
    for j := 0 to m - 1 do Add('+', ANew[j]);
    SetLength(Result, k);
    Exit;
  end;
  { L[i][j]: the longest common subsequence of AOld[i..] and ANew[j..] }
  SetLength(L, n + 1, m + 1);
  for i := n - 1 downto 0 do
    for j := m - 1 downto 0 do
      if AOld[i] = ANew[j] then L[i][j] := L[i + 1][j + 1] + 1
      else if L[i + 1][j] >= L[i][j + 1] then L[i][j] := L[i + 1][j]
      else L[i][j] := L[i][j + 1];
  i := 0;
  j := 0;
  while (i < n) and (j < m) do
    if AOld[i] = ANew[j] then
    begin
      Add(' ', AOld[i]);
      Inc(i);
      Inc(j);
    end
    else if L[i + 1][j] >= L[i][j + 1] then
    begin
      Add('-', AOld[i]);
      Inc(i);
    end
    else
    begin
      Add('+', ANew[j]);
      Inc(j);
    end;
  while i < n do
  begin
    Add('-', AOld[i]);
    Inc(i);
  end;
  while j < m do
  begin
    Add('+', ANew[j]);
    Inc(j);
  end;
  SetLength(Result, k);
end;

function FbDesignDocsPath(const ADb: string): string;
begin
  Result := FbDbPath(ADb) + '/_all_docs?include_docs=true&startkey=' +
    FbEncode('"_design/"') + '&endkey=' + FbEncode('"_design0"');
end;

function FbParseDesignDocs(AJson: TJSONData): TFbDesignDocs;
var
  Rows: TJSONData;
  Doc, Views: TJSONObject;
  i, j, n: Integer;
begin
  Result := nil;
  if not (AJson is TJSONObject) then Exit;
  Rows := TJSONObject(AJson).Find('rows');
  if not (Rows is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(Rows).Count);
  n := 0;
  for i := 0 to TJSONArray(Rows).Count - 1 do
  begin
    Doc := Obj(TJSONArray(Rows)[i], 'doc');
    if Doc = nil then Continue;
    Result[n].Id := Str(Doc, '_id');
    Result[n].Language := Str(Doc, 'language');
    Views := Obj(Doc, 'views');
    if Views <> nil then
    begin
      SetLength(Result[n].Views, Views.Count);
      for j := 0 to Views.Count - 1 do Result[n].Views[j] := Views.Names[j];
    end;
    Inc(n);
  end;
  SetLength(Result, n);
end;

function NamesOf(AObj: TJSONObject; const AKey: string): string;
var
  A: TJSONData;
  i: Integer;
begin
  Result := '';
  if AObj = nil then Exit;
  A := AObj.Find(AKey);
  if not (A is TJSONArray) then Exit;
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if Result <> '' then Result := Result + ', ';
    Result := Result + TJSONArray(A)[i].AsString;
  end;
end;

function FbParseAccess(AJson: TJSONData): TFbAccess;
var
  O: TJSONObject;
begin
  Result := Default(TFbAccess);
  if not (AJson is TJSONObject) then Exit;
  O := TJSONObject(AJson);
  Result.Level := Str(O, 'level');
  Result.Stats := Str(O, 'stats');
  Result.ReadNames := NamesOf(Obj(O, 'read'), 'names');
  Result.ReadRoles := NamesOf(Obj(O, 'read'), 'roles');
  Result.WriteNames := NamesOf(Obj(O, 'write'), 'names');
  Result.WriteRoles := NamesOf(Obj(O, 'write'), 'roles');
  Result.AdminNames := NamesOf(Obj(O, 'admins'), 'names');
  Result.AdminRoles := NamesOf(Obj(O, 'admins'), 'roles');
end;

function FbNamesArray(const AList: string): TJSONArray;
var
  Parts: TStringArray;
  i: Integer;
  L: string;
begin
  Result := TJSONArray.Create;
  L := AList;
  Parts := L.Split([',']);
  for i := 0 to High(Parts) do
    if Trim(Parts[i]) <> '' then Result.Add(Trim(Parts[i]));
end;

function FbAccessBody(const A: TFbAccess): string;
var
  O: TJSONObject;
begin
  O := TJSONObject.Create(['level', A.Level,
    'read', TJSONObject.Create(['names', FbNamesArray(A.ReadNames),
    'roles', FbNamesArray(A.ReadRoles)]),
    'write', TJSONObject.Create(['names', FbNamesArray(A.WriteNames),
    'roles', FbNamesArray(A.WriteRoles)])]);
  try
    if A.Stats <> '' then O.Add('stats', A.Stats);
    Result := O.AsJSON;
  finally
    O.Free;
  end;
end;

function FbParseChanges(AJson: TJSONData; out ALastSeq: string): TFbChanges;
var
  A: TJSONData;
  C: TJSONObject;
  Revs: TJSONData;
  i: Integer;
begin
  Result := nil;
  ALastSeq := '';
  if not (AJson is TJSONObject) then Exit;
  ALastSeq := FbCellText(TJSONObject(AJson).Find('last_seq'));
  A := TJSONObject(AJson).Find('results');
  if not (A is TJSONArray) then Exit;
  SetLength(Result, TJSONArray(A).Count);
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if not (TJSONArray(A)[i] is TJSONObject) then Continue;
    C := TJSONObject(TJSONArray(A)[i]);
    Result[i].Seq := FbCellText(C.Find('seq'));
    Result[i].Id := Str(C, 'id');
    Result[i].Deleted := (C.Find('deleted') <> nil) and
      (C.Find('deleted').JSONType = jtBoolean) and C.Booleans['deleted'];
    Revs := C.Find('changes');
    if (Revs is TJSONArray) and (TJSONArray(Revs).Count > 0) and
      (TJSONArray(Revs)[0] is TJSONObject) then
      Result[i].Rev := Str(TJSONObject(TJSONArray(Revs)[0]), 'rev');
  end;
end;

function PairsTable(AObj: TJSONObject; const AName, AValue: string): TFbTable;
var
  i: Integer;
begin
  Result := Default(TFbTable);
  Result.Columns := [AName, AValue];
  if AObj = nil then Exit;
  SetLength(Result.Rows, AObj.Count);
  SetLength(Result.Ids, AObj.Count);
  for i := 0 to AObj.Count - 1 do
    Result.Rows[i] := [AObj.Names[i], FbCellText(AObj.Items[i])];
end;

function FbUsageTotals(AJson: TJSONData): TFbTable;
begin
  Result := PairsTable(Obj(AJson, 'totals'), 'metric', 'count');
end;

function FbUsageTop(AJson: TJSONData): TFbTable;
var
  A: TJSONData;
  D: TJSONObject;
  i: Integer;
begin
  Result := Default(TFbTable);
  Result.Columns := ['document', 'reads', 'writes', 'read bytes'];
  if not (AJson is TJSONObject) then Exit;
  A := TJSONObject(AJson).Find('top_docs');
  if not (A is TJSONArray) then Exit;
  SetLength(Result.Rows, TJSONArray(A).Count);
  SetLength(Result.Ids, TJSONArray(A).Count);
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if not (TJSONArray(A)[i] is TJSONObject) then Continue;
    D := TJSONObject(TJSONArray(A)[i]);
    Result.Rows[i] := [Str(D, 'id'), IntToStr(Int(D, 'reads')), IntToStr(Int(D, 'writes')),
      FbFormatBytes(Int(D, 'read_bytes'))];
    Result.Ids[i] := Str(D, 'id');
  end;
end;

procedure FbUsageDaily(AJson: TJSONData; const AMetric: string; ADays: TStrings;
  out AValues: specialize TArray<Int64>);
var
  A: TJSONData;
  i: Integer;
begin
  AValues := nil;
  ADays.Clear;
  if not (AJson is TJSONObject) then Exit;
  A := TJSONObject(AJson).Find('daily');
  if not (A is TJSONArray) then Exit;
  SetLength(AValues, TJSONArray(A).Count);
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    ADays.Add(Str(TJSONObject(TJSONArray(A)[i]), 'day'));
    AValues[i] := Int(TJSONObject(TJSONArray(A)[i]), AMetric);
  end;
end;

function FbSizesTable(AJson: TJSONData): TFbTable;
var
  A: TJSONData;
  D: TJSONObject;
  i: Integer;
begin
  Result := Default(TFbTable);
  Result.Columns := ['document', 'total', 'stored', 'body', 'attachments', 'arrays', 'leaves'];
  if not (AJson is TJSONObject) then Exit;
  A := TJSONObject(AJson).Find('docs');
  if not (A is TJSONArray) then Exit;
  SetLength(Result.Rows, TJSONArray(A).Count);
  SetLength(Result.Ids, TJSONArray(A).Count);
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if not (TJSONArray(A)[i] is TJSONObject) then Continue;
    D := TJSONObject(TJSONArray(A)[i]);
    Result.Rows[i] := [Str(D, 'id'), FbFormatBytes(Int(Obj(D, 'total'), 'bytes')),
      FbFormatBytes(Int(Obj(D, 'total'), 'stored')), FbFormatBytes(Int(Obj(D, 'body'), 'bytes')),
      Format('%d (%s)', [Int(Obj(D, 'attachments'), 'count'),
      FbFormatBytes(Int(Obj(D, 'attachments'), 'bytes'))]),
      FbFormatBytes(Int(Obj(D, 'arrays'), 'bytes')),
      IntToStr(Int(Obj(D, 'revisions'), 'leaves'))];
    Result.Ids[i] := Str(D, 'id');
  end;
end;

function FbConfigTable(AJson: TJSONData): TFbTable;
var
  O, Sec: TJSONObject;
  i, j, n: Integer;
begin
  Result := Default(TFbTable);
  Result.Columns := ['section', 'key', 'value'];
  if not (AJson is TJSONObject) then Exit;
  O := TJSONObject(AJson);
  n := 0;
  for i := 0 to O.Count - 1 do
    if O.Items[i] is TJSONObject then Inc(n, TJSONObject(O.Items[i]).Count);
  SetLength(Result.Rows, n);
  SetLength(Result.Ids, n);
  n := 0;
  for i := 0 to O.Count - 1 do
  begin
    if not (O.Items[i] is TJSONObject) then Continue;
    Sec := TJSONObject(O.Items[i]);
    for j := 0 to Sec.Count - 1 do
    begin
      Result.Rows[n] := [O.Names[i], Sec.Names[j], FbCellText(Sec.Items[j])];
      Inc(n);
    end;
  end;
end;

function FbUsersTable(AJson: TJSONData): TFbTable;
var
  Rows: TJSONData;
  D: TJSONObject;
  i, n: Integer;
begin
  Result := Default(TFbTable);
  Result.Columns := ['user', 'roles'];
  if not (AJson is TJSONObject) then Exit;
  Rows := TJSONObject(AJson).Find('rows');
  if not (Rows is TJSONArray) then Exit;
  SetLength(Result.Rows, TJSONArray(Rows).Count);
  SetLength(Result.Ids, TJSONArray(Rows).Count);
  n := 0;
  for i := 0 to TJSONArray(Rows).Count - 1 do
  begin
    D := Obj(TJSONArray(Rows)[i], 'doc');
    if (D = nil) or (Copy(Str(D, '_id'), 1, 17) <> 'org.couchdb.user:') then Continue;
    Result.Rows[n] := [Str(D, 'name'), NamesOf(D, 'roles')];
    Result.Ids[n] := Str(D, '_id');
    Inc(n);
  end;
  SetLength(Result.Rows, n);
  SetLength(Result.Ids, n);
end;

function FbUserDoc(const AName, APassword, ARoles: string; const ARev: string): string;
var
  O: TJSONObject;
begin
  O := TJSONObject.Create(['_id', 'org.couchdb.user:' + AName, 'name', AName, 'type', 'user',
    'roles', FbNamesArray(ARoles)]);
  try
    if APassword <> '' then O.Add('password', APassword);
    if ARev <> '' then O.Add('_rev', ARev);
    Result := O.AsJSON;
  finally
    O.Free;
  end;
end;

function FbReplicationDoc(const ASource, ATarget: string; AContinuous, ACreateTarget: Boolean;
  const ASelector: string): string;
var
  O: TJSONObject;
begin
  O := TJSONObject.Create(['source', ASource, 'target', ATarget]);
  try
    if AContinuous then O.Add('continuous', True);
    if ACreateTarget then O.Add('create_target', True);
    if Trim(ASelector) <> '' then O.Add('selector', GetJSON(ASelector, True));
    Result := O.AsJSON;
  finally
    O.Free;
  end;
end;

function FbCellText(AValue: TJSONData): string;
begin
  if AValue = nil then Result := ''
  else if AValue.JSONType = jtString then Result := AValue.AsString
  else if AValue.JSONType = jtNull then Result := 'null'
  else Result := AValue.AsJSON;
end;

function FbTable(AJson: TJSONData; AMaxColumns: Integer): TFbTable;
var
  Docs: TJSONArray;
  Cols: TStringList;
  O, D: TJSONObject;
  i, j: Integer;
  IsView: Boolean;
begin
  Result := Default(TFbTable);
  { a bare array of objects (_active_tasks): a table of their keys }
  if AJson is TJSONArray then
  begin
    O := TJSONObject.Create(['docs', AJson.Clone]);
    try
      Result := FbTable(O, AMaxColumns);
    finally
      O.Free;
    end;
    Exit;
  end;
  if not (AJson is TJSONObject) then Exit;
  O := TJSONObject(AJson);
  IsView := False;
  if O.Find('jobs') is TJSONArray then Docs := TJSONArray(O.Find('jobs'))
  else if O.Find('docs') is TJSONArray then Docs := TJSONArray(O.Find('docs'))
  else if O.Find('rows') is TJSONArray then
  begin
    Docs := TJSONArray(O.Find('rows'));
    IsView := True;
  end
  else Exit;

  if IsView then
  begin
    { a view's rows (or _search's): id, key, value; a reduced view has no id }
    Result.Columns := ['key', 'value', 'id'];
    SetLength(Result.Rows, Docs.Count);
    SetLength(Result.Ids, Docs.Count);
    for i := 0 to Docs.Count - 1 do
    begin
      SetLength(Result.Rows[i], 3);
      if not (Docs[i] is TJSONObject) then Continue;
      D := TJSONObject(Docs[i]);
      Result.Rows[i][0] := FbCellText(D.Find('key'));
      Result.Rows[i][1] := FbCellText(D.Find('value'));
      Result.Rows[i][2] := FbCellText(D.Find('id'));
      Result.Ids[i] := Result.Rows[i][2];
    end;
    Exit;
  end;

  Cols := TStringList.Create;
  try
    if (Docs.Count > 0) and (Docs[0] is TJSONObject) and (TJSONObject(Docs[0]).Find('_id') <> nil) then
      Cols.Add('_id');
    for i := 0 to Docs.Count - 1 do
    begin
      if i >= 200 then Break;
      if not (Docs[i] is TJSONObject) then Continue;
      D := TJSONObject(Docs[i]);
      for j := 0 to D.Count - 1 do
        if (Cols.IndexOf(D.Names[j]) < 0) and (Cols.Count < AMaxColumns) and
          (D.Names[j] <> '_rev') then Cols.Add(D.Names[j]);
    end;
    Result.Columns := Cols.ToStringArray;
    SetLength(Result.Rows, Docs.Count);
    SetLength(Result.Ids, Docs.Count);
    for i := 0 to Docs.Count - 1 do
    begin
      SetLength(Result.Rows[i], Cols.Count);
      if not (Docs[i] is TJSONObject) then Continue;
      D := TJSONObject(Docs[i]);
      for j := 0 to Cols.Count - 1 do Result.Rows[i][j] := FbCellText(D.Find(Cols[j]));
      Result.Ids[i] := Str(D, '_id');
    end;
  finally
    Cols.Free;
  end;
end;

function FbTableCsv(const ATable: TFbTable): string;

  function Cell(const S: string): string;
  begin
    if (Pos(',', S) > 0) or (Pos('"', S) > 0) or (Pos(#10, S) > 0) or (Pos(#13, S) > 0) then
      Result := '"' + StringReplace(S, '"', '""', [rfReplaceAll]) + '"'
    else
      Result := S;
  end;

var
  i, j: Integer;
  Line: string;
begin
  Result := '';
  Line := '';
  for j := 0 to High(ATable.Columns) do
  begin
    if j > 0 then Line := Line + ',';
    Line := Line + Cell(ATable.Columns[j]);
  end;
  Result := Line + #13#10;
  for i := 0 to High(ATable.Rows) do
  begin
    Line := '';
    for j := 0 to High(ATable.Rows[i]) do
    begin
      if j > 0 then Line := Line + ',';
      Line := Line + Cell(ATable.Rows[i][j]);
    end;
    Result := Result + Line + #13#10;
  end;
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
