{ FairBird - the Local server page: a FairDB server on this computer.

  The fairdb program, the folder it keeps its data in, the port, and the admin.  Start runs
  it; the first time a data folder is used there is no admin yet, so one is made with the
  name and password given here (through the server's config API, which saves it hashed in
  the folder's local.ini) and every later start signs in as that admin.  Once running, the
  window connects to it.  Its output is shown below as it comes.

  The server is FairBird's child: it stops when FairBird quits, and the page says so.  A
  server already answering on the port (the one the installer starts at login, say) is
  offered for connecting to instead of starting a second.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbserverpage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Dialogs, Forms, Graphics, Spin,
  LCLIntf, fbpage, fbclient, fbapi, fbconn, fbserver, fbflat;

type
  TFbServerPage = class(TFbPage)
  private
    FProgram, FData, FAdmin, FPassword: TEdit;
    FPort: TSpinEdit;
    FRemember: TCheckBox;
    FStartBtn, FStopBtn, FConnectBtn: TFbButton;
    FState: TLabel;
    FFirstRun: TLabel;
    FLog: TMemo;
    FShownLines: Integer;
    function Server: TFbLocalServer;
    function Settings: TFbServerSettings;
    procedure Remember;
    procedure StartClick(Sender: TObject);
    procedure StopClick(Sender: TObject);
    procedure ConnectClick(Sender: TObject);
    procedure BrowseProgram(Sender: TObject);
    procedure BrowseData(Sender: TObject);
    procedure OpenData(Sender: TObject);
    procedure DataChange(Sender: TObject);
    function ProfileFor(const AURL: string): TFbProfile;
    { Whether a server already answers at AURL. }
    function Answers(const AURL: string): Boolean;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost);
    procedure Reload; override;
    procedure Shown; override;
    { Shows the server's new output and its state (the window's timer calls it). }
    procedure ShowState;
    { Starts the server as Start does; False with the reason said when it could not. }
    function StartServer: Boolean;
    { for the self-test }
    property DataEdit: TEdit read FData;
    property PortEdit: TSpinEdit read FPort;
    property AdminEdit: TEdit read FAdmin;
    property PasswordEdit: TEdit read FPassword;
    property ProgramEdit: TEdit read FProgram;
  end;

implementation

constructor TFbServerPage.CreateFor(AOwner: TPageControl; AHost: IFbHost);
var
  Box: TPanel;
  Y: Integer;
  S: TFbServerSettings;

  function Row(const ACaption: string): TEdit;
  var
    L: TLabel;
  begin
    L := TLabel.Create(Self);
    L.Parent := Box;
    L.Caption := ACaption;
    L.Left := 12;
    L.Top := Y + 4;
    Result := TEdit.Create(Self);
    Result.Parent := Box;
    Result.Left := 150;
    Result.Top := Y;
    { stretches with the page, leaving room for two buttons on its right }
    Result.Width := Box.Width - 150 - 220;
    Result.Anchors := [akLeft, akTop, akRight];
    Inc(Y, 34);
  end;

  function Side(AEdit: TEdit; const ACaption: string; AClick: TNotifyEvent;
    AOffset: Integer = 0): TFbButton;
  begin
    Result := TFbButton.Create(Self);
    Result.Parent := Box;
    Result.Caption := ACaption;
    Result.SetBounds(AEdit.Left + AEdit.Width + 8 + AOffset, AEdit.Top - 1, 96, 28);
    Result.Anchors := [akTop, akRight];
    Result.OnClick := AClick;
  end;

var
  L: TLabel;
begin
  inherited CreatePage(AOwner, AHost, 'server', 'Local server');
  FStartBtn := AddButton('Start', 'Start the server', @StartClick);
  FStopBtn := AddButton('Stop', 'Stop the server', @StopClick);
  FConnectBtn := AddButton('Connect', 'Connect the window to it', @ConnectClick);
  FState := TLabel.Create(Self);
  AddToBar(FState);
  FState.Layout := tlCenter;
  FState.BorderSpacing.Left := 16;
  FState.Font.Style := [fsBold];

  Box := TPanel.Create(Self);
  Box.Parent := Self;
  Box.Align := alTop;
  Box.BevelOuter := bvNone;
  Box.ParentColor := True;
  { under the page's bar: panels on the same edge stack by their Top }
  Box.Top := FBar.Top + FBar.Height + 1;
  Box.Width := 900;
  Y := 10;
  S := FbLoadServerSettings;

  FProgram := Row('fairdb program');
  FProgram.TextHint := 'found next to FairBird or on PATH';
  FProgram.Text := S.Binary;
  Side(FProgram, 'Browse...', @BrowseProgram);

  FData := Row('Data folder');
  FData.Text := S.DataDir;
  FData.OnChange := @DataChange;
  Side(FData, 'Browse...', @BrowseData);
  Side(FData, 'Open', @OpenData, 104);

  L := TLabel.Create(Self);
  L.Parent := Box;
  L.Caption := 'Port';
  L.Left := 12;
  L.Top := Y + 4;
  FPort := TSpinEdit.Create(Self);
  FPort.Parent := Box;
  FPort.Left := 150;
  FPort.Top := Y;
  FPort.Width := 100;
  FPort.MinValue := 0;
  FPort.MaxValue := 65535;
  FPort.Value := S.Port;
  L := TLabel.Create(Self);
  L.Parent := Box;
  L.Caption := 'on this computer only (127.0.0.1); 0 picks a free one';
  L.Left := 262;
  L.Top := Y + 4;
  Inc(Y, 34);

  FAdmin := Row('Admin');
  FAdmin.Text := S.AdminName;
  FAdmin.Anchors := [akLeft, akTop];
  FAdmin.Width := 240;
  FPassword := Row('Password');
  FPassword.Anchors := [akLeft, akTop];
  FPassword.Width := 240;
  FPassword.EchoMode := emPassword;
  FPassword.PasswordChar := '*';
  FRemember := TCheckBox.Create(Self);
  FRemember.Parent := Box;
  FRemember.Caption := 'Remember the password on this computer';
  FRemember.Left := 150;
  FRemember.Top := Y;
  Inc(Y, 28);

  FFirstRun := TLabel.Create(Self);
  FFirstRun.Parent := Box;
  FFirstRun.Left := 150;
  FFirstRun.Top := Y;
  FFirstRun.Width := 560;
  FFirstRun.AutoSize := False;
  FFirstRun.WordWrap := True;
  FFirstRun.Height := 40;
  Inc(Y, 44);
  Box.Height := Y;

  L := TLabel.Create(Self);
  L.Parent := Self;
  L.Align := alTop;
  L.Top := Y + 10;
  L.BorderSpacing.Left := 12;
  L.BorderSpacing.Bottom := 4;
  L.Caption := 'Server output (the server stops when FairBird quits)';

  FLog := TMemo.Create(Self);
  FLog.Parent := Self;
  FLog.Align := alClient;
  FLog.ReadOnly := True;
  FLog.ScrollBars := ssAutoBoth;
  FLog.WordWrap := False;
  FLog.Font.Name := 'Monospace';
  {$IFDEF WINDOWS}
  FLog.Font.Name := 'Consolas';
  {$ENDIF}
  {$IFDEF DARWIN}
  FLog.Font.Name := 'Menlo';
  {$ENDIF}

  { the saved "local" connection may remember the password }
  DataChange(nil);
  ShowState;
end;

function TFbServerPage.Server: TFbLocalServer;
begin
  Result := FHost.LocalServer;
end;

function TFbServerPage.Settings: TFbServerSettings;
begin
  Result.Binary := Trim(FProgram.Text);
  Result.DataDir := Trim(FData.Text);
  Result.Port := FPort.Value;
  Result.AdminName := Trim(FAdmin.Text);
end;

procedure TFbServerPage.Remember;
begin
  try
    FbSaveServerSettings(Settings);
  except
    { not being able to save the settings is no reason not to start }
  end;
end;

procedure TFbServerPage.Reload;
begin
  ShowState;
end;

procedure TFbServerPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    if Server.Running then
    begin
      F.Values['State'] := 'running';
      F.Values['Address'] := Server.URL;
    end
    else
      F.Values['State'] := 'stopped';
    F.Values['Data folder'] := Trim(FData.Text);
    FHost.Inspect('Local server', F);
  finally
    F.Free;
  end;
end;

procedure TFbServerPage.DataChange(Sender: TObject);
var
  P: TFbProfiles;
  i: Integer;
begin
  if FbDataHasAdmin(Trim(FData.Text)) then
    FFirstRun.Caption := 'This data folder has an admin: sign in with that name and password.'
  else
    FFirstRun.Caption := 'This data folder is new: the first start makes the admin above, ' +
      'with this password. Every later start needs it to sign in.';
  if FPassword.Text = '' then
  begin
    P := TFbProfiles.Create;
    try
      P.Load;
      i := P.IndexOf('local');
      if (i >= 0) and P[i].Remember then
      begin
        FPassword.Text := P[i].Password;
        FRemember.Checked := True;
      end;
    finally
      P.Free;
    end;
  end;
end;

procedure TFbServerPage.ShowState;
var
  i: Integer;
begin
  if Server.Log.Count < FShownLines then FShownLines := 0;
  if Server.Log.Count > FShownLines then
  begin
    FLog.Lines.BeginUpdate;
    try
      for i := FShownLines to Server.Log.Count - 1 do FLog.Lines.Add(Server.Log[i]);
    finally
      FLog.Lines.EndUpdate;
    end;
    FShownLines := Server.Log.Count;
    FLog.SelStart := Length(FLog.Text);
  end;
  if Server.Running then
  begin
    FState.Caption := 'Running at ' + Server.URL;
    FState.Font.Color := clGreen;
  end
  else
  begin
    FState.Caption := 'Stopped';
    FState.Font.Color := clDefault;
  end;
  FStartBtn.Enabled := not Server.Running;
  FStopBtn.Enabled := Server.Running;
  FConnectBtn.Enabled := Server.Running;
  FProgram.Enabled := not Server.Running;
  FData.Enabled := not Server.Running;
  FPort.Enabled := not Server.Running;
end;

function TFbServerPage.ProfileFor(const AURL: string): TFbProfile;
begin
  Result := Default(TFbProfile);
  Result.Name := 'local';
  Result.URL := AURL;
  Result.User := Trim(FAdmin.Text);
  Result.Password := FPassword.Text;
  Result.Remember := FRemember.Checked;
end;

function TFbServerPage.Answers(const AURL: string): Boolean;
var
  C: TFbClient;
  R: TFbRequest;
begin
  C := TFbClient.Create(1);
  R := TFbRequest.Create;
  try
    C.BaseURL := AURL;
    C.TimeoutMs := 1500;
    R.Method := 'GET';
    R.Path := '/_up';
    C.Perform(R);
    Result := R.Status > 0;
  finally
    R.Free;
    C.Free;
  end;
end;

function TFbServerPage.StartServer: Boolean;
var
  S: TFbServerSettings;
  NewFolder: Boolean;
  C: TFbClient;
  R: TFbRequest;
  P: TFbProfiles;
  Existing: string;
begin
  Result := False;
  S := Settings;
  if S.DataDir = '' then
  begin
    FHost.Say('Choose a data folder first');
    Exit;
  end;
  if S.AdminName = '' then
  begin
    FHost.Say('Give the admin a name');
    Exit;
  end;
  NewFolder := not FbDataHasAdmin(S.DataDir);
  if NewFolder and (Length(FPassword.Text) < 4) then
  begin
    MessageDlg('Local server', 'Choose a password for the admin (at least 4 characters): ' +
      'this data folder is new, and its first start makes the admin.', mtInformation, [mbOK], 0);
    Exit;
  end;
  if S.Port > 0 then
  begin
    Existing := Format('http://127.0.0.1:%d', [S.Port]);
    if Answers(Existing) then
    begin
      if MessageDlg('Local server', Format('A server already answers at %s (one started at ' +
        'login, or by another program). Connect to it instead?', [Existing]),
        mtConfirmation, [mbYes, mbNo], 0) = mrYes then
        FHost.ConnectTo(ProfileFor(Existing));
      Exit;
    end;
  end;

  Remember;
  Server.Binary := S.Binary;
  Server.DataDir := S.DataDir;
  Server.Bind := Format('127.0.0.1:%d', [S.Port]);
  Server.Admin := '';
  FHost.Say('Starting the server...');
  Screen.Cursor := crHourGlass;
  try
    Result := Server.Start;
  finally
    Screen.Cursor := crDefault;
  end;
  ShowState;
  if not Result then
  begin
    if FbPortInUse(Server.Error) then
      MessageDlg('Local server', Format('Port %d is in use by another program. Choose ' +
        'another port, or 0 for any free one.', [S.Port]), mtWarning, [mbOK], 0)
    else
      MessageDlg('Local server', 'The server did not start: ' + Server.Error + '.', mtError,
        [mbOK], 0);
    FHost.Say('The server did not start');
    Exit;
  end;

  if NewFolder then
  begin
    { no admin yet, so every request on the loopback is an admin's: make the first one }
    C := TFbClient.Create(1);
    R := TFbRequest.Create;
    try
      C.BaseURL := Server.URL;
      R.Method := 'PUT';
      R.Path := FbConfigPath('admins', S.AdminName);
      R.Body := FbJsonString(FPassword.Text);
      C.Perform(R);
      if not R.Ok then
      begin
        MessageDlg('Local server', 'The server started, but the admin could not be made: ' +
          R.Error + '.', mtError, [mbOK], 0);
        Exit(False);
      end;
    finally
      R.Free;
      C.Free;
    end;
    DataChange(nil);
  end;

  { the "local" saved connection follows the server, so File > Connect finds it too }
  P := TFbProfiles.Create;
  try
    P.Load;
    P.Put(ProfileFor(Server.URL));
    try
      P.Save;
    except
    end;
  finally
    P.Free;
  end;
  FHost.Say('The server is running at ' + Server.URL);
  FHost.ConnectTo(ProfileFor(Server.URL));
end;

procedure TFbServerPage.StartClick(Sender: TObject);
begin
  StartServer;
end;

procedure TFbServerPage.StopClick(Sender: TObject);
begin
  Server.Stop;
  ShowState;
  FHost.Say('The server stopped');
end;

procedure TFbServerPage.ConnectClick(Sender: TObject);
begin
  if Server.Running then FHost.ConnectTo(ProfileFor(Server.URL));
end;

procedure TFbServerPage.BrowseProgram(Sender: TObject);
var
  D: TOpenDialog;
begin
  D := TOpenDialog.Create(Self);
  try
    D.Title := 'The fairdb program';
    if FProgram.Text <> '' then D.FileName := FProgram.Text;
    if D.Execute then FProgram.Text := D.FileName;
  finally
    D.Free;
  end;
end;

procedure TFbServerPage.BrowseData(Sender: TObject);
var
  D: TSelectDirectoryDialog;
begin
  D := TSelectDirectoryDialog.Create(Self);
  try
    D.Title := 'The folder the server keeps its data in';
    D.InitialDir := FData.Text;
    if D.Execute then FData.Text := D.FileName;
  finally
    D.Free;
  end;
end;

procedure TFbServerPage.OpenData(Sender: TObject);
begin
  ForceDirectories(Trim(FData.Text));
  OpenDocument(Trim(FData.Text));
end;

end.
