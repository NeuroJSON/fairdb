{ FairBird - talking to a server.

  Every request goes through a TFbClient: it is queued, made on one of a few worker threads,
  and handed back on the UI thread when the window's timer calls Pump.  So nothing in the
  window ever waits on the network, and a slow answer (a large listing, a view building) does
  not hold up the others: there are two workers, so a click is answered while a long request
  is still running.

  A request names the object that asked for it.  When a page closes it calls Forget with
  itself, and whatever was still on its way to it is dropped instead of being delivered to a
  freed object.

  No LCL here: the unit tests drive it against a real server, without a display.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbclient;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, syncobjs, fpjson, jsonparser, fphttpclient, opensslsockets, openssl,
  base64, Process;

type
  TFbRequest = class;
  TFbDoneEvent = procedure(ARequest: TFbRequest) of object;

  { One request: made on the UI thread, filled on a worker, handed back by Pump. }
  TFbRequest = class
  public
    Method: string;
    Path: string;             // from the server's root: '/_all_dbs', '/db/doc?rev=...'
    Body: RawByteString;
    ContentType: string;      // of Body; application/json when there is one and this is ''
    Accept: string;           // application/json when ''
    Headers: TStringArray;    // more request headers, 'Name: value'
    Owner: TObject;           // who asked (Forget drops what is on its way to it)
    OnDone: TFbDoneEvent;
    Tag: PtrInt;              // the caller's, untouched
    { results }
    Status: Integer;          // HTTP status; 0 when there was no answer
    Response: RawByteString;
    ResponseType: string;     // the Content-Type the server sent
    ETag: string;
    ResponseHeaders: TStringArray; // every header of the answer, 'Name: value'
    Error: string;            // why there was no answer, or the server's error and reason
    Millis: Int64;
    Json: TJSONData;          // the answer parsed, when it is JSON (owned by the request)
    destructor Destroy; override;
    { 2xx }
    function Ok: Boolean;
    { The answer as an object, or nil. }
    function JsonObject: TJSONObject;
    function JsonArray: TJSONArray;
    { A header of the answer, '' when it has none (names compared without case). }
    function Header(const AName: string): string;
  end;

  TFbLogEvent = procedure(ARequest: TFbRequest) of object;

  { A server and how to sign in to it, and the queue of requests to it. }
  TFbClient = class
  private
    FLock: TCriticalSection;
    FWant, FRunning, FDone: TList;
    FWorkers: array of TThread;
    FBusy: Integer;
    FStopping: Boolean;
    FWake: TEvent;
    FBaseURL, FUser, FPassword: string;
    FSSLWhy: string;
    FSSLTried: Boolean;
    FRequests: Integer;
    FOnLog: TFbLogEvent;
    FUseCurl: Boolean;
    FCurl: string;
    function TakeWanted: TFbRequest;
    procedure CurlPerform(ARequest: TFbRequest; const AURL: string);
    procedure Finished(ARequest: TFbRequest);
    procedure SetBaseURL(const AValue: string);
  public
    TimeoutMs: Integer;
    constructor Create(AWorkers: Integer = 4);
    destructor Destroy; override;
    { Makes ARequest here, now, on the calling thread.  The workers call it; so do the tests
      and anything that must have its answer before it can go on. }
    procedure Perform(ARequest: TFbRequest);
    { Queues ARequest (owned from now on). }
    procedure Send(ARequest: TFbRequest);
    { A request, queued: the usual way to ask. }
    function Ask(const AMethod, APath: string; AOwner: TObject; AOnDone: TFbDoneEvent;
      const ABody: RawByteString = ''; ATag: PtrInt = 0): TFbRequest;
    { Hands the finished requests back: OnLog, then each one's OnDone, then frees it.  Called
      by the window's timer; returns whether there was anything. }
    function Pump: Boolean;
    { Drops every request AOwner asked for: those not yet made are not made, those on their
      way are not delivered. }
    procedure Forget(AOwner: TObject);
    { Requests queued or running. }
    function Pending: Integer;
    { Pumps until nothing is pending or AMaxMs has passed (the tests' way of waiting). }
    function Settle(AMaxMs: Integer): Boolean;
    { The server's address with no trailing slash; user and password for Basic sign-in. }
    property BaseURL: string read FBaseURL write SetBaseURL;
    property User: string read FUser write FUser;
    property Password: string read FPassword write FPassword;
    property OnLog: TFbLogEvent read FOnLog write FOnLog;
    { HTTP requests made so far. }
    property Requests: Integer read FRequests;
    { Every request through the system's curl program instead of fphttpclient: what https
      falls back to where OpenSSL cannot be loaded (Windows and macOS ship curl, and it uses
      their own TLS).  The tests set it to check that path over plain http. }
    property UseCurl: Boolean read FUseCurl write FUseCurl;
  end;

{ The curl command that makes the same request: what the activity pane copies.  The password
  is never written out; curl asks for it (-u user). }
function FbCurlCommand(AClient: TFbClient; ARequest: TFbRequest): string;

{ The curl program: on PATH, or where Windows and macOS keep theirs; '' when there is none. }
function FbFindCurl: string;

{ Quotes S for a POSIX shell. }
function FbShellQuote(const S: string): string;

implementation

{$IFDEF UNIX}
uses
  BaseUnix;
{$ENDIF}

type
  TFbWorker = class(TThread)
  private
    FClient: TFbClient;
  protected
    procedure Execute; override;
  public
    constructor Create(AClient: TFbClient);
  end;

procedure Digest(ARequest: TFbRequest); forward;

{ TFbRequest }

destructor TFbRequest.Destroy;
begin
  Json.Free;
  inherited Destroy;
end;

function TFbRequest.Ok: Boolean;
begin
  Result := (Status >= 200) and (Status < 300);
end;

function TFbRequest.JsonObject: TJSONObject;
begin
  if Json is TJSONObject then Result := TJSONObject(Json) else Result := nil;
end;

function TFbRequest.JsonArray: TJSONArray;
begin
  if Json is TJSONArray then Result := TJSONArray(Json) else Result := nil;
end;

function TFbRequest.Header(const AName: string): string;
var
  i, c: Integer;
begin
  Result := '';
  for i := 0 to High(ResponseHeaders) do
  begin
    c := Pos(':', ResponseHeaders[i]);
    if (c > 1) and SameText(Trim(Copy(ResponseHeaders[i], 1, c - 1)), AName) then
      Exit(Trim(Copy(ResponseHeaders[i], c + 1, MaxInt)));
  end;
end;

{ TFbWorker }

constructor TFbWorker.Create(AClient: TFbClient);
begin
  FClient := AClient;
  FreeOnTerminate := False;
  inherited Create(False);
end;

procedure TFbWorker.Execute;
var
  R: TFbRequest;
begin
  while not Terminated do
  begin
    R := FClient.TakeWanted;
    if R = nil then
    begin
      FClient.FWake.WaitFor(200);
      Continue;
    end;
    try
      FClient.Perform(R);
    except
      on E: Exception do
      begin
        R.Status := 0;
        R.Error := E.Message;
      end;
    end;
    FClient.Finished(R);
  end;
end;

{ TFbClient }

constructor TFbClient.Create(AWorkers: Integer);
var
  i: Integer;
begin
  inherited Create;
  FLock := TCriticalSection.Create;
  FWant := TList.Create;
  FRunning := TList.Create;
  FDone := TList.Create;
  FWake := TEvent.Create(nil, False, False, '');
  TimeoutMs := 30000;
  if AWorkers < 1 then AWorkers := 1;
  SetLength(FWorkers, AWorkers);
  for i := 0 to High(FWorkers) do FWorkers[i] := TFbWorker.Create(Self);
end;

destructor TFbClient.Destroy;
var
  i: Integer;
begin
  FStopping := True;
  for i := 0 to High(FWorkers) do FWorkers[i].Terminate;
  for i := 0 to High(FWorkers) do FWake.SetEvent;
  for i := 0 to High(FWorkers) do
  begin
    FWorkers[i].WaitFor;
    FWorkers[i].Free;
  end;
  for i := 0 to FWant.Count - 1 do TObject(FWant[i]).Free;
  for i := 0 to FDone.Count - 1 do TObject(FDone[i]).Free;
  FWant.Free;
  FRunning.Free;
  FDone.Free;
  FWake.Free;
  FLock.Free;
  inherited Destroy;
end;

procedure TFbClient.SetBaseURL(const AValue: string);
begin
  FBaseURL := AValue;
  while (FBaseURL <> '') and (FBaseURL[Length(FBaseURL)] = '/') do
    SetLength(FBaseURL, Length(FBaseURL) - 1);
end;

function TFbClient.TakeWanted: TFbRequest;
begin
  Result := nil;
  FLock.Acquire;
  try
    if FStopping or (FWant.Count = 0) then Exit;
    Result := TFbRequest(FWant[0]);
    FWant.Delete(0);
    FRunning.Add(Result);
    Inc(FBusy);
  finally
    FLock.Release;
  end;
end;

procedure TFbClient.Finished(ARequest: TFbRequest);
begin
  FLock.Acquire;
  try
    Dec(FBusy);
    FRunning.Remove(ARequest);
    FDone.Add(ARequest);
  finally
    FLock.Release;
  end;
end;

procedure TFbClient.Send(ARequest: TFbRequest);
begin
  FLock.Acquire;
  try
    FWant.Add(ARequest);
  finally
    FLock.Release;
  end;
  FWake.SetEvent;
end;

function TFbClient.Ask(const AMethod, APath: string; AOwner: TObject;
  AOnDone: TFbDoneEvent; const ABody: RawByteString; ATag: PtrInt): TFbRequest;
begin
  Result := TFbRequest.Create;
  Result.Method := AMethod;
  Result.Path := APath;
  Result.Owner := AOwner;
  Result.OnDone := AOnDone;
  Result.Body := ABody;
  Result.Tag := ATag;
  Send(Result);
end;

procedure TFbClient.Forget(AOwner: TObject);

  { Requests being made or made already are kept (a worker holds the first kind), but no
    longer belong to anyone: Pump frees them without calling back.  A worker never reads
    Owner or OnDone, so clearing them under the lock is safe while it runs. }
  procedure Orphan(AList: TList);
  var
    i: Integer;
  begin
    for i := 0 to AList.Count - 1 do
      if TFbRequest(AList[i]).Owner = AOwner then
      begin
        TFbRequest(AList[i]).OnDone := nil;
        TFbRequest(AList[i]).Owner := nil;
      end;
  end;

var
  i: Integer;
begin
  if AOwner = nil then Exit;
  FLock.Acquire;
  try
    for i := FWant.Count - 1 downto 0 do
      if TFbRequest(FWant[i]).Owner = AOwner then
      begin
        TObject(FWant[i]).Free;
        FWant.Delete(i);
      end;
    Orphan(FRunning);
    Orphan(FDone);
  finally
    FLock.Release;
  end;
end;

function TFbClient.Pending: Integer;
begin
  FLock.Acquire;
  try
    Result := FWant.Count + FBusy;
  finally
    FLock.Release;
  end;
end;

function TFbClient.Pump: Boolean;
var
  R: TFbRequest;
begin
  Result := False;
  repeat
    R := nil;
    FLock.Acquire;
    try
      if FDone.Count > 0 then
      begin
        R := TFbRequest(FDone[0]);
        FDone.Delete(0);
      end;
    finally
      FLock.Release;
    end;
    if R = nil then Break;
    Result := True;
    try
      if Assigned(FOnLog) then FOnLog(R);
      if Assigned(R.OnDone) then R.OnDone(R);
    finally
      R.Free;
    end;
  until False;
end;

function TFbClient.Settle(AMaxMs: Integer): Boolean;
var
  Deadline: QWord;
begin
  Deadline := GetTickCount64 + QWord(AMaxMs);
  repeat
    Pump;
    if Pending = 0 then
    begin
      Pump;
      Exit(True);
    end;
    Sleep(5);
  until GetTickCount64 > Deadline;
  Result := False;
end;

procedure TFbClient.Perform(ARequest: TFbRequest);
var
  Http: TFPHTTPClient;
  Sent, Got: TMemoryStream;
  Start: QWord;
  URL, Why: string;
  i: Integer;
begin
  Start := GetTickCount64;
  URL := FBaseURL + ARequest.Path;
  if SameText(Copy(URL, 1, 6), 'https:') then
  begin
    FLock.Acquire;
    try
      if not FSSLTried then
      begin
        FSSLTried := True;
        if not IsSSLloaded and not InitSSLInterface then
          FSSLWhy := 'no TLS library (OpenSSL) on this computer, so https:// addresses ' +
            'cannot be reached';
      end;
      Why := FSSLWhy;
    finally
      FLock.Release;
    end;
    if Why <> '' then
    begin
      { no OpenSSL here: the system's curl speaks TLS with the system's own library }
      if FbFindCurl <> '' then
      begin
        CurlPerform(ARequest, URL);
        ARequest.Millis := GetTickCount64 - Start;
        Exit;
      end;
      ARequest.Status := 0;
      ARequest.Error := Why;
      ARequest.Millis := 0;
      Exit;
    end;
  end;
  if FUseCurl then
  begin
    CurlPerform(ARequest, URL);
    ARequest.Millis := GetTickCount64 - Start;
    Exit;
  end;

  Http := TFPHTTPClient.Create(nil);
  Sent := nil;
  Got := TMemoryStream.Create;
  try
    Http.IOTimeout := TimeoutMs;
    Http.ConnectTimeout := 10000;
    Http.KeepConnection := False;
    if ARequest.Accept = '' then Http.AddHeader('Accept', 'application/json')
    else Http.AddHeader('Accept', ARequest.Accept);
    if FUser <> '' then
      Http.AddHeader('Authorization', 'Basic ' + EncodeStringBase64(FUser + ':' + FPassword));
    for i := 0 to High(ARequest.Headers) do
      if Pos(':', ARequest.Headers[i]) > 1 then
        Http.AddHeader(Trim(Copy(ARequest.Headers[i], 1, Pos(':', ARequest.Headers[i]) - 1)),
          Trim(Copy(ARequest.Headers[i], Pos(':', ARequest.Headers[i]) + 1, MaxInt)));
    if ARequest.Body <> '' then
    begin
      Sent := TMemoryStream.Create;
      Sent.WriteBuffer(ARequest.Body[1], Length(ARequest.Body));
      Sent.Position := 0;
      Http.RequestBody := Sent;
      if ARequest.ContentType = '' then Http.AddHeader('Content-Type', 'application/json')
      else Http.AddHeader('Content-Type', ARequest.ContentType);
    end
    else if (ARequest.Method = 'PUT') or (ARequest.Method = 'POST') then
      Http.AddHeader('Content-Length', '0');
    try
      { No allowed codes: every status is an answer, not an exception. }
      Http.HTTPMethod(ARequest.Method, URL, Got, []);
      ARequest.Status := Http.ResponseStatusCode;
      ARequest.ResponseType := Http.ResponseHeaders.Values['Content-Type'];
      ARequest.ETag := Http.ResponseHeaders.Values['ETag'];
      ARequest.ResponseHeaders := Http.ResponseHeaders.ToStringArray;
      SetLength(ARequest.Response, Got.Size);
      if Got.Size > 0 then Move(Got.Memory^, ARequest.Response[1], Got.Size);
    except
      on Ex: Exception do
      begin
        ARequest.Status := 0;
        ARequest.Error := Ex.Message;
      end;
    end;
    FLock.Acquire;
    Inc(FRequests);
    FLock.Release;
  finally
    Http.RequestBody := nil;
    Sent.Free;
    Got.Free;
    Http.Free;
  end;
  ARequest.Millis := GetTickCount64 - Start;
  Digest(ARequest);
end;

{ The answer read: parsed when it is JSON, and CouchDB's error and reason made the message. }
procedure Digest(ARequest: TFbRequest);
var
  E: TJSONData;
begin
  if (ARequest.Response <> '') and (Pos('json', LowerCase(ARequest.ResponseType)) > 0) then
    try
      ARequest.Json := GetJSON(ARequest.Response, True);
    except
      ARequest.Json := nil;
    end;
  { CouchDB's errors are an object with "error" and "reason": the reason is the message. }
  if (ARequest.Status >= 400) and (ARequest.Error = '') then
  begin
    ARequest.Error := 'HTTP ' + IntToStr(ARequest.Status);
    if ARequest.Json is TJSONObject then
    begin
      E := TJSONObject(ARequest.Json).Find('reason');
      if (E <> nil) and (E.JSONType = jtString) and (E.AsString <> '') then
        ARequest.Error := E.AsString
      else
      begin
        E := TJSONObject(ARequest.Json).Find('error');
        if (E <> nil) and (E.JSONType = jtString) then ARequest.Error := E.AsString;
      end;
    end;
  end;
end;

function FbFindCurl: string;
const
  Name = 'curl' {$IFDEF WINDOWS} + '.exe'{$ENDIF};
begin
  Result := ExeSearch(Name, GetEnvironmentVariable('PATH'));
  {$IFDEF WINDOWS}
  if (Result = '') and FileExists(GetEnvironmentVariable('SystemRoot') + '\System32\curl.exe') then
    Result := GetEnvironmentVariable('SystemRoot') + '\System32\curl.exe';
  {$ENDIF}
  {$IFDEF DARWIN}
  if (Result = '') and FileExists('/usr/bin/curl') then Result := '/usr/bin/curl';
  {$ENDIF}
end;

{ The request made by the curl program.  What would identify the user -- the Authorization
  header -- and the body go in files only the user can read, never on the command line,
  where every process on the machine could see them; both are removed after. }
procedure TFbClient.CurlPerform(ARequest: TFbRequest; const AURL: string);
var
  P: TProcess;
  Cfg, BodyFile, Out: string;
  L: TStringList;
  Buf: array[0..65535] of Byte;
  n, i, Cut: Integer;
  Got: TMemoryStream;
  Head, Line: string;
  Lines: TStringArray;
  Stop: QWord;

  { a value in curl's config syntax: quoted, with \ and " escaped }
  function Esc(const S: string): string;
  begin
    Result := '"' + StringReplace(StringReplace(S, '\', '\\', [rfReplaceAll]), '"', '\"',
      [rfReplaceAll]) + '"';
  end;

begin
  if FCurl = '' then FCurl := FbFindCurl;
  if FCurl = '' then
  begin
    ARequest.Status := 0;
    ARequest.Error := 'no curl program on this computer';
    Exit;
  end;
  Cfg := GetTempFileName(GetTempDir(False), 'fbcurl');
  BodyFile := '';
  L := TStringList.Create;
  P := nil;
  Got := TMemoryStream.Create;
  try
    L.Add('silent');
    L.Add('show-error');
    L.Add('include');
    L.Add('request = ' + Esc(ARequest.Method));
    L.Add('max-time = ' + IntToStr(TimeoutMs div 1000 + 1));
    if ARequest.Accept = '' then L.Add('header = "Accept: application/json"')
    else L.Add('header = ' + Esc('Accept: ' + ARequest.Accept));
    if FUser <> '' then
      L.Add('header = ' + Esc('Authorization: Basic ' + EncodeStringBase64(FUser + ':' + FPassword)));
    for i := 0 to High(ARequest.Headers) do L.Add('header = ' + Esc(ARequest.Headers[i]));
    if ARequest.Body <> '' then
    begin
      if ARequest.ContentType = '' then L.Add('header = "Content-Type: application/json"')
      else L.Add('header = ' + Esc('Content-Type: ' + ARequest.ContentType));
      BodyFile := GetTempFileName(GetTempDir(False), 'fbbody');
      with TFileStream.Create(BodyFile, fmCreate) do
        try
          WriteBuffer(ARequest.Body[1], Length(ARequest.Body));
        finally
          Free;
        end;
      L.Add('data-binary = ' + Esc('@' + BodyFile));
    end
    else if (ARequest.Method = 'PUT') or (ARequest.Method = 'POST') then
      L.Add('header = "Content-Length: 0"');
    L.Add('url = ' + Esc(AURL));
    { the file is made empty and private before the password goes in }
    with TFileStream.Create(Cfg, fmCreate) do Free;
    {$IFDEF UNIX}
    FpChmod(Cfg, &600);
    {$ENDIF}
    L.SaveToFile(Cfg);

    P := TProcess.Create(nil);
    P.Executable := FCurl;
    P.Parameters.Add('--config');
    P.Parameters.Add(Cfg);
    P.Options := [poUsePipes, poNoConsole];
    P.Execute;
    Stop := GetTickCount64 + QWord(TimeoutMs) + 5000;
    { read as it comes: a full pipe would stop curl, and curl would never end }
    repeat
      n := 0;
      if P.Output.NumBytesAvailable > 0 then
      begin
        n := P.Output.Read(Buf, SizeOf(Buf));
        if n > 0 then Got.WriteBuffer(Buf, n);
      end;
      if (n = 0) and not P.Running then Break;
      if n = 0 then Sleep(2);
    until GetTickCount64 > Stop;
    while P.Output.NumBytesAvailable > 0 do
    begin
      n := P.Output.Read(Buf, SizeOf(Buf));
      if n <= 0 then Break;
      Got.WriteBuffer(Buf, n);
    end;
    if P.Running then P.Terminate(1);
    P.WaitOnExit;
    Out := '';
    SetLength(Out, Got.Size);
    if Got.Size > 0 then Move(Got.Memory^, Out[1], Got.Size);
    if (P.ExitStatus <> 0) and (Out = '') then
    begin
      ARequest.Status := 0;
      L.Clear;
      try
        L.LoadFromStream(P.Stderr);
      except
      end;
      ARequest.Error := 'curl could not reach the server: ' + Trim(L.Text);
      if Trim(L.Text) = '' then ARequest.Error := Format('curl failed (exit %d)', [P.ExitStatus]);
      Exit;
    end;
    { the answer: header blocks (a 100 Continue first, perhaps), a blank line, the body }
    Head := '';
    repeat
      Cut := Pos(#13#10#13#10, Out);
      if Cut = 0 then Break;
      Head := Copy(Out, 1, Cut - 1);
      Delete(Out, 1, Cut + 3);
    until (Copy(Head, 1, 5) <> 'HTTP/') or (Pos(' 100 ', Copy(Head, 1, 16)) = 0);
    Lines := Head.Split([#13#10]);
    ARequest.Status := 0;
    if Length(Lines) > 0 then
    begin
      Line := Lines[0];
      i := Pos(' ', Line);
      if i > 0 then ARequest.Status := StrToIntDef(Copy(Line, i + 1, 3), 0);
    end;
    SetLength(ARequest.ResponseHeaders, 0);
    for i := 1 to High(Lines) do
      if Pos(':', Lines[i]) > 1 then
      begin
        SetLength(ARequest.ResponseHeaders, Length(ARequest.ResponseHeaders) + 1);
        ARequest.ResponseHeaders[High(ARequest.ResponseHeaders)] := Lines[i];
      end;
    ARequest.ResponseType := ARequest.Header('Content-Type');
    ARequest.ETag := ARequest.Header('ETag');
    ARequest.Response := Out;
    FLock.Acquire;
    Inc(FRequests);
    FLock.Release;
    Digest(ARequest);
  finally
    Got.Free;
    P.Free;
    L.Free;
    DeleteFile(Cfg);
    if BodyFile <> '' then DeleteFile(BodyFile);
  end;
end;

function FbShellQuote(const S: string): string;
begin
  Result := '''' + StringReplace(S, '''', '''\''''', [rfReplaceAll]) + '''';
end;

function FbCurlCommand(AClient: TFbClient; ARequest: TFbRequest): string;
var
  i: Integer;
begin
  Result := 'curl';
  if ARequest.Method <> 'GET' then Result := Result + ' -X ' + ARequest.Method;
  if AClient.User <> '' then Result := Result + ' -u ' + FbShellQuote(AClient.User);
  for i := 0 to High(ARequest.Headers) do
    Result := Result + ' -H ' + FbShellQuote(ARequest.Headers[i]);
  if ARequest.Body <> '' then
  begin
    if ARequest.ContentType = '' then
      Result := Result + ' -H ''Content-Type: application/json'''
    else
      Result := Result + ' -H ' + FbShellQuote('Content-Type: ' + ARequest.ContentType);
    if Pos('json', LowerCase(ARequest.ContentType + 'json')) > 0 then
      Result := Result + ' -d ' + FbShellQuote(ARequest.Body)
    else
      Result := Result + ' --data-binary @file';
  end;
  Result := Result + ' ' + FbShellQuote(AClient.BaseURL + ARequest.Path);
end;

end.
