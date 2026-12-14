{ FairBird - tests of the headless units: fbapi, fbconn, and fbclient and fbserver against a
  real FairDB server.

  The server is the fairdb program named by FAIRDB_BIN, or the one cargo built in this
  repository (target/debug, then target/release).  Without one, the server half is skipped
  and says so; the rest still runs.

  Exits with the number of failures.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
program fbcoretest;

{$mode objfpc}{$H+}

uses
 {$IFDEF UNIX}
  cthreads, BaseUnix,
 {$ENDIF}
  Classes, SysUtils, fpjson, jsonparser, fbapi, fbconn, fbclient, fbserver, fbjd;

var
  Failures: Integer = 0;
  Checks: Integer = 0;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    Inc(Checks);
    if AOk then Exit;
    Inc(Failures);
    WriteLn('FAIL: ', AWhat);
  end;

  procedure Same(const AGot, AWant, AWhat: string);
  begin
    Check(AGot = AWant, AWhat + ': got <' + AGot + '>, want <' + AWant + '>');
  end;

  function TempDir(const AName: string): string;
  begin
    Result := IncludeTrailingPathDelimiter(GetTempDir(False)) +
      Format('fairbird-%s-%d', [AName, GetProcessID]);
  end;

  procedure RemoveTree(const ADir: string);
  var
    R: TSearchRec;
  begin
    if FindFirst(IncludeTrailingPathDelimiter(ADir) + '*', faAnyFile, R) = 0 then
    begin
      repeat
        if (R.Name = '.') or (R.Name = '..') then Continue;
        if (R.Attr and faDirectory) <> 0 then
          RemoveTree(IncludeTrailingPathDelimiter(ADir) + R.Name)
        else
          DeleteFile(IncludeTrailingPathDelimiter(ADir) + R.Name);
      until FindNext(R) <> 0;
      FindClose(R);
    end;
    RemoveDir(ADir);
  end;

  { ------------------------------------------------------------------ fbapi -- }

  procedure TestApi;
  var
    J: TJSONData;
    Info: TFbServerInfo;
    Db: TFbDbInfo;
    Rows: TFbDocRows;
    Total: Int64;
    Why: string;
    Many: specialize TArray<TFbDbInfo>;
  begin
    Same(FbEncode('a/b c+d'), 'a%2Fb%20c%2Bd', 'FbEncode');
    Same(FbEncode('sub-01_x.y~'), 'sub-01_x.y~', 'FbEncode keeps unreserved');
    Same(FbDbPath('study/one'), '/study%2Fone', 'FbDbPath');
    Same(FbDocPath('db', '_design/v1'), '/db/_design/v1', 'design doc path');
    Same(FbDocPath('db', '_local/x y'), '/db/_local/x%20y', 'local doc path');
    Same(FbDocPath('db', 'sub-01/anat'), '/db/sub-01%2Fanat', 'doc id with slash');
    Same(FbJsonString('a"b\c'), '"a\"b\\c"', 'FbJsonString');
    Same(FbAllDocsPath('db', '', 50, 0), '/db/_all_docs?limit=50', 'all docs first page');
    Same(FbAllDocsPath('db', 'k', 50, 1), '/db/_all_docs?limit=50&skip=1&startkey=%22k%22',
      'all docs next page');
    Check(Pos('&endkey=%22sub%EF%BF%B0%22', FbAllDocsPath('db', '', 10, 0, 'sub')) > 0,
      'prefix endkey: ' + FbAllDocsPath('db', '', 10, 0, 'sub'));
    Same(FbDbsInfoBody(['a', 'b"c']), '{"keys":["a","b\"c"]}', 'dbs_info body');

    Check(FbValidDbName('study_01/raw', Why), 'valid db name');
    Check(not FbValidDbName('Study', Why) and (Pos('lowercase', Why) > 0), 'uppercase first');
    Check(not FbValidDbName('a b', Why) and (Pos('" "', Why) > 0), 'space in name: ' + Why);
    Check(not FbValidDbName('', Why), 'empty name');

    Same(FbFormatBytes(512), '512 B', 'bytes');
    Same(FbFormatBytes(1536), '1.5 KiB', 'KiB');
    Same(FbFormatBytes(250 * 1024 * 1024), '250 MiB', 'MiB');
    Same(FbFormatCount(1234567), '1,234,567', 'count');
    Same(FbFormatCount(12), '12', 'small count');

    J := GetJSON('{"couchdb":"Welcome","version":"3.5.0","vendor":{"name":"fairdb","version":"0.1.0"}}');
    try
      Info := FbParseServerInfo(J, nil);
      Check(Info.IsFairDB, 'FairDB recognised');
      Same(Info.Version, '0.1.0', 'FairDB version from vendor');
      Same(Info.Vendor, 'FairDB', 'vendor name');
    finally
      J.Free;
    end;

    J := GetJSON('{"db_name":"x","doc_count":3,"doc_del_count":1,"update_seq":"5-abc",' +
      '"sizes":{"file":4096,"active":100}}');
    try
      Db := FbParseDbInfo(J);
      Check(Db.Valid and (Db.Name = 'x') and (Db.DocCount = 3) and (Db.DelCount = 1) and
        (Db.FileSize = 4096) and (Db.ActiveSize = 100) and (Db.UpdateSeq = '5-abc'),
        'db info parsed');
    finally
      J.Free;
    end;

    J := GetJSON('[{"key":"a","info":{"db_name":"a","doc_count":2}},{"key":"gone","error":"not_found"}]');
    try
      Many := FbParseDbsInfo(J);
      Check((Length(Many) = 2) and Many[0].Valid and (Many[0].DocCount = 2) and
        not Many[1].Valid and (Many[1].Name = 'gone'), 'dbs_info parsed');
    finally
      J.Free;
    end;

    J := GetJSON('{"total_rows":3,"offset":0,"rows":[{"id":"a","key":"a","value":{"rev":"1-x"}},' +
      '{"key":"zz","error":"not_found"},{"id":"b","key":"b","value":{"rev":"2-y","deleted":true}}]}');
    try
      Rows := FbParseAllDocs(J, Total);
      Check((Total = 3) and (Length(Rows) = 2) and (Rows[0].Id = 'a') and (Rows[0].Rev = '1-x') and
        not Rows[0].Deleted and Rows[1].Deleted, 'all docs parsed');
    finally
      J.Free;
    end;
  end;

  { ----------------------------------------------------------------- fbconn -- }

  procedure TestProfiles;
  var
    Dir, F: string;
    P: TFbProfile;
    L: TFbProfiles;
    Text: TStringList;
  {$IFDEF UNIX}
    St: Stat;
  {$ENDIF}
  begin
    Same(FbNormalizeURL('localhost:5984/'), 'http://localhost:5984', 'normalize url');
    Same(FbNormalizeURL(' https://neurojson.io:7777 '), 'https://neurojson.io:7777', 'keeps https');
    Same(FbNormalizeURL(''), '', 'empty url');
    Same(FbProfileNameFor('http://127.0.0.1:5984'), '127.0.0.1', 'name drops the usual port');
    Same(FbProfileNameFor('https://neurojson.io:7777/'), 'neurojson.io:7777', 'name keeps a port');

    Dir := TempDir('conn');
    F := IncludeTrailingPathDelimiter(Dir) + 'connections.ini';
    L := TFbProfiles.Create(F);
    try
      P := Default(TFbProfile);
      P.Name := 'local';
      P.URL := 'http://127.0.0.1:5984';
      P.User := 'adm';
      P.Password := 'secret';
      P.Remember := False;
      L.Put(P);
      P.Name := 'kept';
      P.Remember := True;
      P.Password := 'pa=ss';
      L.Put(P);
      L.Last := 'kept';
      L.Save;
    finally
      L.Free;
    end;
    Text := TStringList.Create;
    try
      Text.LoadFromFile(F);
      Check(Pos('secret', Text.Text) = 0, 'a password not to remember is not written');
    finally
      Text.Free;
    end;
  {$IFDEF UNIX}
    Check((FpStat(F, St) = 0) and ((St.st_mode and &077) = 0), 'connections.ini is private');
  {$ENDIF}
    L := TFbProfiles.Create(F);
    try
      L.Load;
      Check(L.Count = 2, 'two profiles back');
      Same(L.Last, 'kept', 'last connection');
      Check((L.IndexOf('local') >= 0) and (L[L.IndexOf('local')].Password = ''),
        'no password for local');
      Check((L.IndexOf('kept') >= 0) and (L[L.IndexOf('kept')].Password = 'pa=ss'),
        'remembered password with = in it');
      L.Delete('local');
      Check(L.Count = 1, 'delete');
    finally
      L.Free;
    end;
    RemoveTree(Dir);
  end;

  { ------------------------------------------------- fbclient and fbserver -- }

type
  TCatcher = class
    Got: Integer;
    LastStatus: Integer;
    Logged: Integer;
    procedure Done(R: TFbRequest);
    procedure Log(R: TFbRequest);
  end;

  procedure TCatcher.Done(R: TFbRequest);
  begin
    Inc(Got);
    LastStatus := R.Status;
  end;

  procedure TCatcher.Log(R: TFbRequest);
  begin
    Inc(Logged);
  end;

  function ServerBinary: string;
  var
    Root: string;
  begin
    Result := GetEnvironmentVariable('FAIRDB_BIN');
    if (Result <> '') and FileExists(Result) then Exit;
    Root := ExpandFileName(ExtractFilePath(ParamStr(0)) + '../../target/');
    Result := Root + 'debug/fairdb' {$IFDEF WINDOWS} + '.exe'{$ENDIF};
    if FileExists(Result) then Exit;
    Result := Root + 'release/fairdb' {$IFDEF WINDOWS} + '.exe'{$ENDIF};
    if not FileExists(Result) then Result := '';
  end;

  function Call(C: TFbClient; const AMethod, APath: string; const ABody: string = ''): TFbRequest;
  begin
    Result := TFbRequest.Create;
    Result.Method := AMethod;
    Result.Path := APath;
    Result.Body := ABody;
    C.Perform(Result);
  end;

  procedure TestServer;
  var
    S: TFbLocalServer;
    C: TFbClient;
    R, R2: TFbRequest;
    Info: TFbServerInfo;
    Names: TStringArray;
    Rows: TFbDocRows;
    Total: Int64;
    Cat, Gone: TCatcher;
    Body: string;
    i: Integer;
    Many: specialize TArray<TFbDbInfo>;
  begin
    S := TFbLocalServer.Create;
    C := TFbClient.Create;
    Cat := TCatcher.Create;
    Gone := TCatcher.Create;
    try
      S.Binary := ServerBinary;
      if S.Binary = '' then
      begin
        WriteLn('  (no fairdb program: set FAIRDB_BIN or cargo build; server tests skipped)');
        Exit;
      end;
      S.DataDir := TempDir('server');
      RemoveTree(S.DataDir);
      S.Bind := '127.0.0.1:0';
      S.Admin := 'adm:pass';
      Check(S.Start, 'server starts: ' + S.Error);
      if S.URL = '' then Exit;
      Check(Copy(S.URL, 1, 17) = 'http://127.0.0.1:', 'its address: ' + S.URL);

      C.BaseURL := S.URL + '/';
      Same(C.BaseURL, S.URL, 'trailing slash dropped');
      C.User := 'adm';
      C.Password := 'pass';

      R := Call(C, 'GET', '/');
      R2 := Call(C, 'GET', '/_session');
      try
        Check(R.Ok and (R.JsonObject <> nil), 'GET / answers JSON');
        Info := FbParseServerInfo(R.Json, R2.Json);
        Check(Info.IsFairDB, 'it is FairDB');
        Same(Info.UserName, 'adm', 'signed in as adm');
        Check(Info.IsAdmin, 'adm is an admin');
      finally
        R.Free;
        R2.Free;
      end;

      R := Call(C, 'PUT', FbDbPath('fb-test/one'));
      Check(R.Status = 201, 'create database: ' + IntToStr(R.Status) + ' ' + R.Error);
      R.Free;
      R := Call(C, 'PUT', FbDbPath('fb-test/one'));
      Check((R.Status = 412) and (R.Error <> '') and (R.Error <> 'HTTP 412'),
        'creating it again: the reason is the message: ' + R.Error);
      R.Free;

      R := Call(C, 'GET', '/_all_dbs');
      try
        Names := FbParseNames(R.Json);
        Check(Length(Names) > 0, 'all dbs');
        i := 0;
        while (i < Length(Names)) and (Names[i] <> 'fb-test/one') do Inc(i);
        Check(i < Length(Names), 'the new database is listed');
      finally
        R.Free;
      end;

      Body := '{"docs":[';
      for i := 1 to 25 do
      begin
        if i > 1 then Body := Body + ',';
        Body := Body + Format('{"_id":"sub-%.2d/anat","n":%d}', [i, i]);
      end;
      Body := Body + ',{"_id":"other"}]}';
      R := Call(C, 'POST', FbDbPath('fb-test/one') + '/_bulk_docs', Body);
      Check(R.Status = 201, '_bulk_docs: ' + IntToStr(R.Status) + ' ' + R.Error);
      R.Free;

      R := Call(C, 'POST', '/_dbs_info', FbDbsInfoBody(['fb-test/one', 'no-such-db']));
      try
        Many := FbParseDbsInfo(R.Json);
        Check((Length(Many) = 2) and Many[0].Valid and (Many[0].DocCount = 26),
          '_dbs_info counts the documents');
        Check((Length(Many) = 2) and not Many[1].Valid, 'a missing database is not valid');
      finally
        R.Free;
      end;

      R := Call(C, 'GET', FbAllDocsPath('fb-test/one', '', 10, 0, 'sub-'));
      try
        Rows := FbParseAllDocs(R.Json, Total);
        Check((Length(Rows) = 10) and (Rows[0].Id = 'sub-01/anat') and (Total = 26),
          'first page of a prefix');
      finally
        R.Free;
      end;
      R := Call(C, 'GET', FbAllDocsPath('fb-test/one', Rows[9].Id, 10, 1, 'sub-'));
      try
        Rows := FbParseAllDocs(R.Json, Total);
        Check((Length(Rows) = 10) and (Rows[0].Id = 'sub-11/anat'), 'second page');
      finally
        R.Free;
      end;
      R := Call(C, 'GET', FbAllDocsPath('fb-test/one', Rows[9].Id, 10, 1, 'sub-'));
      try
        Rows := FbParseAllDocs(R.Json, Total);
        Check((Length(Rows) = 5) and (Rows[4].Id = 'sub-25/anat'),
          'last page stops at the prefix (no "other")');
      finally
        R.Free;
      end;

      R := Call(C, 'GET', FbDocPath('fb-test/one', 'sub-03/anat'));
      Check(R.Ok and (R.JsonObject <> nil) and (R.JsonObject.Integers['n'] = 3) and (R.ETag <> ''),
        'a document with a slash in its id, and its ETag');
      R.Free;

      R := Call(C, 'GET', FbDbPath('no-such-db'));
      Check((R.Status = 404) and (R.Error <> ''), 'missing database: ' + R.Error);
      R.Free;

      { the queue: answers come back through Pump, logged first }
      C.OnLog := @Cat.Log;
      for i := 1 to 6 do C.Ask('GET', '/_up', Cat, @Cat.Done);
      Check(C.Settle(10000), 'queued requests settle');
      Check(Cat.Got = 6, 'every queued request answered: ' + IntToStr(Cat.Got));
      Check(Cat.Logged = 6, 'every answer logged');
      Check(Cat.LastStatus = 200, '_up is 200');

      { a forgotten owner hears nothing }
      for i := 1 to 4 do C.Ask('GET', '/_all_dbs', Gone, @Gone.Done);
      C.Forget(Gone);
      C.Settle(10000);
      Check(Gone.Got = 0, 'forgotten requests are not delivered: ' + IntToStr(Gone.Got));

      { the wrong password }
      C.Password := 'nope';
      R := Call(C, 'GET', '/_all_dbs');
      Check(R.Status = 401, 'wrong password is 401: ' + IntToStr(R.Status));
      R.Free;
      C.Password := 'pass';

      R := TFbRequest.Create;
      try
        R.Method := 'PUT';
        R.Path := '/db/x';
        R.Body := '{"a":"it''s"}';
        Same(FbCurlCommand(C, R), 'curl -X PUT -u ''adm'' -H ''Content-Type: application/json'' ' +
          '-d ''{"a":"it''\''''s"}'' ''' + S.URL + '/db/x''', 'curl command');
        Check(Pos('pass', FbCurlCommand(C, R)) = 0, 'curl command has no password');
      finally
        R.Free;
      end;

      R := Call(C, 'DELETE', FbDbPath('fb-test/one'));
      Check(R.Ok, 'delete database: ' + R.Error);
      R.Free;

      { the same through curl, as https goes where OpenSSL is missing }
      if FbFindCurl <> '' then
      begin
        C.UseCurl := True;
        R := Call(C, 'PUT', FbDbPath('fb-curl'));
        Check(R.Status = 201, 'curl: create a database: ' + IntToStr(R.Status) + ' ' + R.Error);
        R.Free;
        R := Call(C, 'PUT', FbDocPath('fb-curl', 'a/b'), '{"x": "it''s \"q\""}');
        Check(R.Status = 201, 'curl: a document with a body');
        R.Free;
        R := Call(C, 'GET', FbDocPath('fb-curl', 'a/b'));
        Check(R.Ok and (R.JsonObject <> nil) and (R.JsonObject.Get('x', '') = 'it''s "q"') and
          (R.ETag <> '') and (R.Header('Content-Type') <> ''), 'curl: read back, with its headers');
        R.Free;
        R := Call(C, 'GET', FbDbPath('no-such-db'));
        Check((R.Status = 404) and (R.Error <> '') and (R.Error <> 'HTTP 404'),
          'curl: the reason of a 404');
        R.Free;
        C.Password := 'wrong';
        R := Call(C, 'GET', '/_all_dbs');
        Check(R.Status = 401, 'curl: a wrong password is 401');
        R.Free;
        C.Password := 'pass';
        R := Call(C, 'DELETE', FbDbPath('fb-curl'));
        R.Free;
        C.UseCurl := False;
      end
      else
        WriteLn('  (no curl: its path is not tested)');

      S.Stop;
      Check(not S.Running, 'server stopped');
      Check(S.Log.Count > 0, 'its output was kept');
      R := Call(C, 'GET', '/_up');
      Check((R.Status = 0) and (R.Error <> ''), 'no server: no answer, and why: ' + R.Error);
      R.Free;

      { a server that cannot start says why }
      S.DataDir := TempDir('server');
      S.Bind := 'not-an-address';
      Check(not S.Start(5000) and (S.Error <> ''), 'a bad --bind fails with a reason: ' + S.Error);
    finally
      C.Free;
      S.Free;
      Cat.Free;
      Gone.Free;
      RemoveTree(TempDir('server'));
    end;
  end;

  { ------------------------------------------- the local server's first run -- }

  procedure TestFirstRun;
  var
    S2Port: string;
    S: TFbLocalServer;
    C: TFbClient;
    R: TFbRequest;
    Dir, F: string;
    Set1, Set2: TFbServerSettings;
    Ini: TStringList;
  begin
    Same(FbConfigPath('admins', 'a b'), '/_node/_local/_config/admins/a%20b', 'config path');

    F := IncludeTrailingPathDelimiter(TempDir('settings')) + 'settings.ini';
    Set1 := FbLoadServerSettings(F);
    Check((Set1.Port = 5984) and (Set1.AdminName = 'admin') and (Set1.DataDir = FbDefaultDataDir),
      'default server settings');
    Set1.Binary := '/opt/x/fairdb';
    Set1.DataDir := '/data/dir with space';
    Set1.Port := 6001;
    Set1.AdminName := 'root';
    FbSaveServerSettings(Set1, F);
    Set2 := FbLoadServerSettings(F);
    Check((Set2.Binary = Set1.Binary) and (Set2.DataDir = Set1.DataDir) and (Set2.Port = 6001) and
      (Set2.AdminName = 'root'), 'server settings round trip');
    RemoveTree(TempDir('settings'));

    S := TFbLocalServer.Create;
    C := TFbClient.Create;
    try
      S.Binary := ServerBinary;
      if S.Binary = '' then Exit;
      Dir := TempDir('firstrun');
      RemoveTree(Dir);
      S.DataDir := Dir;
      S.Bind := '127.0.0.1:0';
      Check(not FbDataHasAdmin(Dir), 'a new data folder has no admin');
      Check(S.Start, 'first start, no admin: ' + S.Error);
      C.BaseURL := S.URL;
      { no admin yet: everyone is one on the loopback, so the first admin can be made }
      R := TFbRequest.Create;
      R.Method := 'PUT';
      R.Path := FbConfigPath('admins', 'boss');
      R.Body := FbJsonString('s3cret pw');
      C.Perform(R);
      Check(R.Ok, 'the first admin is made: ' + R.Error);
      R.Free;
      S.Stop;
      Check(FbDataHasAdmin(Dir), 'the admin is in local.ini');
      Ini := TStringList.Create;
      try
        Ini.LoadFromFile(IncludeTrailingPathDelimiter(Dir) + 'local.ini');
        Check(Pos('s3cret', Ini.Text) = 0, 'and its password is hashed there');
      finally
        Ini.Free;
      end;

      { started again with nothing said about admins: the one saved is the admin }
      Check(S.Start, 'second start: ' + S.Error);
      C.BaseURL := S.URL;
      R := TFbRequest.Create;
      R.Method := 'GET';
      R.Path := '/_all_dbs';
      C.Perform(R);
      Check(R.Status = 401, 'no longer an admin party: ' + IntToStr(R.Status));
      R.Free;
      C.User := 'boss';
      C.Password := 's3cret pw';
      R := TFbRequest.Create;
      R.Method := 'GET';
      R.Path := '/_all_dbs';
      C.Perform(R);
      Check(R.Ok, 'the saved admin signs in: ' + IntToStr(R.Status));
      R.Free;
      S.Stop;

      { a port already taken: the server says so, and Start says why }
      S.Bind := '127.0.0.1:0';
      Check(S.Start, 'a server to take a port');
      S2Port := Copy(S.URL, LastDelimiter(':', S.URL) + 1, MaxInt);
      with TFbLocalServer.Create do
        try
          Binary := S.Binary;
          DataDir := Dir + '-2';
          Bind := '127.0.0.1:' + S2Port;
          Check(not Start(5000) and (Error <> ''), 'a port in use fails: ' + Error);
          Check(FbPortInUse(Error), 'and is recognised as one: ' + Error);
        finally
          Free;
          RemoveTree(Dir + '-2');
        end;
      S.Stop;
    finally
      C.Free;
      S.Free;
      RemoveTree(TempDir('firstrun'));
    end;
  end;

  procedure TestDocHelpers;
  var
    J: TJSONData;
    Revs: TFbRevInfos;
    Atts: TFbAttachments;
    Folders: TFbFolders;
    A, B: TStringList;
    D: TFbDiff;
    Text: string;
    i: Integer;
  begin
    Same(FbAttachmentPath('db', 'sub-01/anat', 'func/run 1/bold.nii.gz'),
      '/db/sub-01%2Fanat/func/run%201/bold.nii.gz', 'attachment path keeps its folders');
    Same(FbTreePath('db', 'study1/sub-01/'), '/db/_tree/study1/sub-01/', 'tree folder path');
    Same(FbTreePath('db', ''), '/db/_tree/', 'tree root');
    Same(FbTreePath('db', 'a b/c'), '/db/_tree/a%20b/c', 'tree doc path');
    Same(FbGuessType('x.PNG'), 'image/png', 'png');
    Same(FbGuessType('scan.nii.gz'), 'application/gzip', 'nii.gz');
    Same(FbGuessType('a.jnii'), 'application/json', 'jnii');
    Same(FbGuessType('noext'), 'application/octet-stream', 'unknown');

    J := GetJSON('{"path":"","folders":[{"name":"s1","path":"s1/","docs":7},{"name":"s2","path":"s2/"}],"docs":[]}');
    try
      Folders := FbParseFolders(J);
      Check((Length(Folders) = 2) and (Folders[0].Docs = 7) and (Folders[1].Docs = -1) and
        (Folders[1].Path = 's2/'), 'folders parsed');
    finally
      J.Free;
    end;
    J := GetJSON('{"_id":"a","_rev":"3-c","_revs_info":[{"rev":"3-c","status":"available"},' +
      '{"rev":"2-b","status":"missing"}],"_conflicts":["3-x"],' +
      '"_attachments":{"f/a.txt":{"content_type":"text/plain","length":5,"digest":"md5-x","revpos":2,"stub":true}}}');
    try
      Revs := FbParseRevsInfo(J);
      Check((Length(Revs) = 2) and (Revs[1].Status = 'missing'), 'revs_info parsed');
      Check((Length(FbParseConflicts(J)) = 1) and (FbParseConflicts(J)[0] = '3-x'), 'conflicts');
      Atts := FbParseAttachments(J);
      Check((Length(Atts) = 1) and (Atts[0].Name = 'f/a.txt') and (Atts[0].Length = 5) and
        (Atts[0].RevPos = 2), 'attachments parsed');
    finally
      J.Free;
    end;

    A := TStringList.Create;
    B := TStringList.Create;
    try
      A.Text := 'a'#10'b'#10'c'#10'd';
      B.Text := 'a'#10'c'#10'd'#10'e';
      D := FbDiffLines(A, B);
      Text := '';
      for i := 0 to High(D) do Text := Text + D[i].Kind + D[i].Text + '|';
      Same(Text, ' a|-b| c| d|+e|', 'line diff');
      D := FbDiffLines(A, B, 2);
      Check((Length(D) = 8) and (D[0].Kind = '-') and (D[7].Kind = '+'), 'large texts as wholes');
    finally
      A.Free;
      B.Free;
    end;
  end;

  procedure TestQueryHelpers;
  var
    J: TJSONData;
    T: TFbTable;
    D: TFbDesignDocs;
  begin
    Check(Pos('startkey=%22_design%2F%22&endkey=%22_design0%22', FbDesignDocsPath('db')) > 0,
      'design docs path');
    J := GetJSON('{"rows":[{"id":"_design/a","doc":{"_id":"_design/a","views":{"v1":{},"v2":{}}}},' +
      '{"id":"_design/b","doc":{"_id":"_design/b","language":"query"}}]}');
    try
      D := FbParseDesignDocs(J);
      Check((Length(D) = 2) and (Length(D[0].Views) = 2) and (D[0].Views[1] = 'v2') and
        (D[1].Language = 'query') and (Length(D[1].Views) = 0), 'design docs parsed');
    finally
      J.Free;
    end;
    J := GetJSON('{"docs":[{"_id":"a","_rev":"1-x","n":1,"s":"x,y"},{"_id":"b","m":{"k":2}}],"bookmark":"g1"}');
    try
      T := FbTable(J);
      Check((Length(T.Columns) = 4) and (T.Columns[0] = '_id') and (T.Columns[1] = 'n') and
        (T.Columns[3] = 'm'), 'find columns: ' + string.Join(',', T.Columns));
      Check((T.Rows[1][3] = '{ "k" : 2 }') and (T.Ids[1] = 'b') and (T.Rows[1][1] = ''),
        'find cells: ' + T.Rows[1][3]);
      Same(FbTableCsv(T), '_id,n,s,m'#13#10'a,1,"x,y",'#13#10'b,,,"{ ""k"" : 2 }"'#13#10, 'csv');
    finally
      J.Free;
    end;
    J := GetJSON('{"total_rows":2,"rows":[{"id":"d1","key":["a",1],"value":null},{"key":null,"value":5}]}');
    try
      T := FbTable(J);
      Check((Length(T.Columns) = 3) and (T.Rows[0][0] = '["a", 1]') and (T.Rows[0][1] = 'null') and
        (T.Ids[0] = 'd1') and (T.Ids[1] = '') and (T.Rows[1][1] = '5'), 'view rows: ' + T.Rows[0][0]);
    finally
      J.Free;
    end;
  end;

  procedure TestAdminHelpers;
  var
    J: TJSONData;
    A: TFbAccess;
    C: TFbChanges;
    Last: string;
    T: TFbTable;
    Days: TStringList;
    V: specialize TArray<Int64>;
  begin
    J := GetJSON('{"db":"t","level":"readers","read":{"names":["ann","bob"],"roles":["lab"]},' +
      '"write":{"names":[],"roles":[]},"admins":{"names":[],"roles":["_admin"]},"stats":"readers"}');
    try
      A := FbParseAccess(J);
      Check((A.Level = 'readers') and (A.ReadNames = 'ann, bob') and (A.ReadRoles = 'lab') and
        (A.AdminRoles = '_admin') and (A.Stats = 'readers'), 'access parsed');
    finally
      J.Free;
    end;
    A.Level := 'public';
    A.WriteNames := ' carl ,';
    Same(FbAccessBody(A), '{ "level" : "public", "read" : { "names" : ["ann", "bob"], "roles" : ["lab"] }, ' +
      '"write" : { "names" : ["carl"], "roles" : [] }, "stats" : "readers" }', 'access body');
    J := GetJSON('{"results":[{"seq":"3-a","id":"x","changes":[{"rev":"1-b"}]},' +
      '{"seq":"4-c","id":"y","changes":[{"rev":"2-d"}],"deleted":true}],"last_seq":"4-c"}');
    try
      C := FbParseChanges(J, Last);
      Check((Length(C) = 2) and (C[1].Deleted) and (C[1].Rev = '2-d') and (Last = '4-c'), 'changes');
    finally
      J.Free;
    end;
    J := GetJSON('{"totals":{"doc_reads":2},"daily":[{"day":"2026-12-12"},{"day":"2026-12-13","doc_reads":2}],' +
      '"top_docs":[{"id":"q1","reads":2,"writes":1}]}');
    Days := TStringList.Create;
    try
      T := FbUsageTotals(J);
      Check((Length(T.Rows) = 1) and (T.Rows[0][1] = '2'), 'usage totals');
      T := FbUsageTop(J);
      Check((Length(T.Rows) = 1) and (T.Ids[0] = 'q1') and (T.Rows[0][1] = '2'), 'usage top');
      FbUsageDaily(J, 'doc_reads', Days, V);
      Check((Days.Count = 2) and (V[0] = 0) and (V[1] = 2), 'usage daily');
    finally
      Days.Free;
      J.Free;
    end;
    J := GetJSON('{"couchdb":{"max_document_size":"8000000"},"admins":{"adm":"-pbkdf2-x"}}');
    try
      T := FbConfigTable(J);
      Check((Length(T.Rows) = 2) and (T.Rows[1][0] = 'admins') and (T.Rows[1][1] = 'adm'), 'config');
    finally
      J.Free;
    end;
    J := GetJSON('{"rows":[{"doc":{"_id":"_design/_auth"}},{"doc":{"_id":"org.couchdb.user:ann",' +
      '"name":"ann","roles":["lab","x"]}}]}');
    try
      T := FbUsersTable(J);
      Check((Length(T.Rows) = 1) and (T.Rows[0][1] = 'lab, x') and (T.Ids[0] = 'org.couchdb.user:ann'),
        'users');
    finally
      J.Free;
    end;
    Same(FbUserDoc('ann', 'pw', 'lab'), '{ "_id" : "org.couchdb.user:ann", "name" : "ann", ' +
      '"type" : "user", "roles" : ["lab"], "password" : "pw" }', 'user doc');
    Same(FbReplicationDoc('a', 'http://h/b', True, False, '{"n":1}'),
      '{ "source" : "a", "target" : "http://h/b", "continuous" : true, "selector" : { "n" : 1 } }',
      'replication doc');
    J := GetJSON('[{"type":"indexer","database":"t","progress":50}]');
    try
      T := FbTable(J);
      Check((Length(T.Columns) = 3) and (T.Columns[0] = 'type') and (T.Rows[0][2] = '50'),
        'a bare array as a table');
    finally
      J.Free;
    end;
  end;

  procedure TestArrays;
  var
    J: TJSONData;
    A: TFbArray;
    Raw: RawByteString;
    W: Word;
  begin
    J := GetJSON('{"_ArrayType_":"double","_ArraySize_":[2,3],"_ArrayZipType_":"zlib",' +
      '"_ArrayZipSize_":6,"_ArrayZipData_":"eJxjYACBD/YMEOAAoTigtACUFoHSUg4ASdMCtg=="}');
    try
      Check(FbDecodeJData(TJSONObject(J), A), 'a zlib JData array decodes');
      Check((Length(A.Dims) = 2) and (A.Dims[1] = 3) and (FbArrayValue(A, 5) = 6.5),
        'its shape and last value');
    finally
      J.Free;
    end;
    J := GetJSON('{"_ArrayType_":"uint8","_ArraySize_":[4],"_ArrayData_":[1,2,3,250]}');
    try
      Check(FbDecodeJData(TJSONObject(J), A) and (FbArrayValue(A, 3) = 250), 'an inline JData array');
    finally
      J.Free;
    end;
    SetLength(Raw, 4);
    W := 513;
    Move(W, Raw[1], 2);
    W := 65535;
    Move(W, Raw[3], 2);
    Check(FbRawArray('uint16', '1,2', Raw, A) and (FbArrayValue(A, 0) = 513) and
      (FbArrayValue(A, 1) = 65535), 'raw bytes as _region sends them');
    Check(not FbRawArray('uint16', '3', Raw, A), 'a size that does not match the bytes is refused');
    Check(not FbRawArray('complex', '2', Raw, A), 'an unknown type is refused');
  end;

begin
  TestApi;
  TestDocHelpers;
  TestQueryHelpers;
  TestAdminHelpers;
  TestArrays;
  TestProfiles;
  TestServer;
  TestFirstRun;
  WriteLn(Format('fbcoretest: %d checks, %d failures', [Checks, Failures]));
  Halt(Failures);
end.
