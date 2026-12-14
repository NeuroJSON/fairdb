{ FairBird - the Databases page: every database on the server, with its counts and sizes.

  The names come first (GET /_all_dbs) and the rows appear at once; the counts and sizes
  follow in batches of 50 (POST /_dbs_info), so a server with thousands of databases shows its
  list immediately and fills it in.  A double click opens the database.

  Deleting asks for the database's name to be typed, as Fauxton does: a database is deleted
  with everything in it, and a click is too easy to make by mistake.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbdbspage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Dialogs, Forms, LCLType, Graphics,
  fbpage, fbclient, fbapi, fbflat;

type
  TFbDatabasesPage = class(TFbPage)
  private
    FFilter: TEdit;
    FList: TListView;
    FNames: TStringArray;
    FCount: TLabel;
    { shown when the server will not list its databases to this user }
    FRefused: TPanel;
    FRefusedText: TLabel;
    FOpenName: TEdit;
    procedure SignInClick(Sender: TObject);
    procedure OpenNameClick(Sender: TObject);
    procedure OpenNameKeyPress(Sender: TObject; var AKey: Char);
    procedure GotNames(R: TFbRequest);
    procedure GotInfo(R: TFbRequest);
    procedure GotCreated(R: TFbRequest);
    procedure GotDeleted(R: TFbRequest);
    procedure Fill;
    procedure BuildRefused;
    procedure FilterChange(Sender: TObject);
    procedure ListDblClick(Sender: TObject);
    procedure ListKeyDown(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure ListSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
    procedure ReloadClick(Sender: TObject);
    procedure NewClick(Sender: TObject);
    procedure DeleteClick(Sender: TObject);
    procedure OpenClick(Sender: TObject);
    function Selected: string;
  public
    constructor CreatePage(AOwner: TPageControl; AHost: IFbHost; const AKey, ACaption: string);
      override;
    procedure Reload; override;
    procedure Shown; override;
    { The rows shown (the self-test reads them). }
    property List: TListView read FList;
    { The notice that the server would not list its databases (the self-test reads it). }
    property Refused: TPanel read FRefused;
    { Asks for a name and creates the database (the toolbar's "New database"). }
    procedure NewDatabase;
    { Asks for confirmation and deletes ADb. }
    procedure DeleteDatabase(const ADb: string);
  end;

implementation

const
  BatchSize = 50;

constructor TFbDatabasesPage.CreatePage(AOwner: TPageControl; AHost: IFbHost;
  const AKey, ACaption: string);
var
  Col: TListColumn;
begin
  inherited CreatePage(AOwner, AHost, AKey, ACaption);
  AddButton('Open', 'Open the selected database (Enter)', @OpenClick);
  AddButton('New database...', 'Create a database', @NewClick);
  AddButton('Delete...', 'Delete the selected database and everything in it', @DeleteClick);
  AddButton('Refresh', 'List the databases again (F5)', @ReloadClick);

  FFilter := TEdit.Create(Self);
  AddToBar(FFilter);
  FFilter.BorderSpacing.Left := 18;
  FFilter.Width := 220;
  FFilter.TextHint := 'Filter by name';
  FFilter.OnChange := @FilterChange;

  FCount := TLabel.Create(Self);
  AddToBar(FCount);
  FCount.Layout := tlCenter;
  FCount.BorderSpacing.Left := 12;

  BuildRefused;

  FList := TListView.Create(Self);
  FList.Parent := Self;
  FList.Align := alClient;
  FList.ViewStyle := vsReport;
  FList.ReadOnly := True;
  FList.RowSelect := True;
  FList.MultiSelect := False;
  FList.SortType := stNone;
  FList.OnDblClick := @ListDblClick;
  FList.OnKeyDown := @ListKeyDown;
  FList.OnSelectItem := @ListSelect;
  Col := FList.Columns.Add;
  Col.Caption := 'Database';
  Col.Width := 300;
  Col := FList.Columns.Add;
  Col.Caption := 'Documents';
  Col.Width := 110;
  Col.Alignment := taRightJustify;
  Col := FList.Columns.Add;
  Col.Caption := 'Deleted';
  Col.Width := 90;
  Col.Alignment := taRightJustify;
  Col := FList.Columns.Add;
  Col.Caption := 'On disk';
  Col.Width := 100;
  Col.Alignment := taRightJustify;
  Col := FList.Columns.Add;
  Col.Caption := 'Live data';
  Col.Width := 100;
  Col.Alignment := taRightJustify;
end;

procedure TFbDatabasesPage.BuildRefused;
var
  Row: TPanel;
  B: TFbButton;
begin
  FRefused := TPanel.Create(Self);
  FRefused.Parent := Self;
  FRefused.Align := alTop;
  FRefused.Top := 100;
  FRefused.AutoSize := True;
  FRefused.BorderSpacing.Around := 12;
  FRefused.ParentColor := True;
  FRefused.Visible := False;
  FRefusedText := TLabel.Create(Self);
  FRefusedText.Parent := FRefused;
  FRefusedText.Align := alTop;
  FRefusedText.WordWrap := True;
  FRefusedText.BorderSpacing.Bottom := 10;
  Row := TPanel.Create(Self);
  Row.Parent := FRefused;
  Row.Align := alTop;
  Row.Top := 100;
  Row.Height := 30;
  Row.ParentColor := True;
  B := TFbButton.Create(Self);
  B.Parent := Row;
  B.Align := alLeft;
  B.Caption := 'Sign in...';
  B.Hint := 'Sign in with a user name and password';
  B.ShowHint := True;
  B.AutoSize := True;
  B.Constraints.MinWidth := 90;
  B.OnClick := @SignInClick;
  FOpenName := TEdit.Create(Self);
  FOpenName.Parent := Row;
  FOpenName.Align := alLeft;
  FOpenName.Left := 300;
  FOpenName.Width := 240;
  FOpenName.BorderSpacing.Left := 18;
  FOpenName.TextHint := 'database name, e.g. openneuro';
  FOpenName.OnKeyPress := @OpenNameKeyPress;
  B := TFbButton.Create(Self);
  B.Parent := Row;
  B.Align := alLeft;
  B.Left := 600;
  B.Caption := 'Open';
  B.Hint := 'Open the database of that name';
  B.ShowHint := True;
  B.AutoSize := True;
  B.Constraints.MinWidth := 72;
  B.BorderSpacing.Left := 6;
  B.OnClick := @OpenNameClick;
end;

procedure TFbDatabasesPage.SignInClick(Sender: TObject);
begin
  FHost.SignIn;
end;

procedure TFbDatabasesPage.OpenNameClick(Sender: TObject);
begin
  if Trim(FOpenName.Text) <> '' then FHost.OpenDatabase(Trim(FOpenName.Text));
end;

procedure TFbDatabasesPage.OpenNameKeyPress(Sender: TObject; var AKey: Char);
begin
  if AKey = #13 then
  begin
    AKey := #0;
    OpenNameClick(Sender);
  end;
end;

procedure TFbDatabasesPage.Reload;
begin
  FHost.Say('Listing the databases...');
  Ask('GET', '/_all_dbs', @GotNames);
end;

procedure TFbDatabasesPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Databases'] := FbFormatCount(Length(FNames));
    FHost.Inspect('Databases', F);
  finally
    F.Free;
  end;
end;

procedure TFbDatabasesPage.GotNames(R: TFbRequest);
var
  i, n: Integer;
  Batch: array of string;
begin
  if not R.Ok then
  begin
    FHost.Say('Could not list the databases: ' + R.Error);
    if (R.Status = 401) or (R.Status = 403) then
    begin
      if FHost.ServerInfo.UserName = '' then
        FRefusedText.Caption := 'This server lists its databases only to users who sign in. ' +
          'Its databases may still be open to read: open one by its name.'
      else
        FRefusedText.Caption := 'This server lists its databases only to its admins, and ' +
          FHost.ServerInfo.UserName + ' is not one. Open a database by its name, or sign in ' +
          'as an admin.';
      FRefused.Visible := True;
    end;
    Exit;
  end;
  FRefused.Visible := False;
  FNames := FbParseNames(R.Json);
  Fill;
  FHost.Say(Format('%s databases', [FbFormatCount(Length(FNames))]));
  Shown;
  { counts and sizes, a batch at a time; the tag is where the batch starts }
  i := 0;
  while i < Length(FNames) do
  begin
    n := Length(FNames) - i;
    if n > BatchSize then n := BatchSize;
    Batch := Copy(FNames, i, n);
    Ask('POST', '/_dbs_info', @GotInfo, FbDbsInfoBody(Batch), i);
    Inc(i, n);
  end;
end;

procedure TFbDatabasesPage.Fill;
var
  i: Integer;
  It: TListItem;
  Want: string;
begin
  Want := LowerCase(Trim(FFilter.Text));
  FList.Items.BeginUpdate;
  try
    FList.Items.Clear;
    for i := 0 to High(FNames) do
    begin
      if (Want <> '') and (Pos(Want, LowerCase(FNames[i])) = 0) then Continue;
      It := FList.Items.Add;
      It.Caption := FNames[i];
      It.SubItems.Add('');
      It.SubItems.Add('');
      It.SubItems.Add('');
      It.SubItems.Add('');
    end;
  finally
    FList.Items.EndUpdate;
  end;
  if Want = '' then FCount.Caption := Format('%s databases', [FbFormatCount(Length(FNames))])
  else
    FCount.Caption := Format('%s of %s databases', [FbFormatCount(FList.Items.Count),
      FbFormatCount(Length(FNames))]);
end;

procedure TFbDatabasesPage.GotInfo(R: TFbRequest);
var
  Rows: specialize TArray<TFbDbInfo>;
  i: Integer;
  It: TListItem;
begin
  if not R.Ok then
  begin
    { An older CouchDB without _dbs_info, or a user who may not ask: the names stay. }
    FHost.Say('Database sizes are not available: ' + R.Error);
    Exit;
  end;
  Rows := FbParseDbsInfo(R.Json);
  for i := 0 to High(Rows) do
  begin
    if not Rows[i].Valid then Continue;
    It := FList.FindCaption(0, Rows[i].Name, False, True, False);
    if It = nil then Continue;
    It.SubItems[0] := FbFormatCount(Rows[i].DocCount);
    It.SubItems[1] := FbFormatCount(Rows[i].DelCount);
    It.SubItems[2] := FbFormatBytes(Rows[i].FileSize);
    It.SubItems[3] := FbFormatBytes(Rows[i].ActiveSize);
  end;
end;

procedure TFbDatabasesPage.FilterChange(Sender: TObject);
begin
  Fill;
end;

function TFbDatabasesPage.Selected: string;
begin
  if FList.Selected = nil then Result := '' else Result := FList.Selected.Caption;
end;

procedure TFbDatabasesPage.ListDblClick(Sender: TObject);
begin
  OpenClick(Sender);
end;

procedure TFbDatabasesPage.ListKeyDown(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if AKey = VK_RETURN then
  begin
    OpenClick(Sender);
    AKey := 0;
  end
  else if AKey = VK_DELETE then
  begin
    DeleteClick(Sender);
    AKey := 0;
  end;
end;

procedure TFbDatabasesPage.ListSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
var
  F: TStringList;
begin
  if not Selected or (Item = nil) then Exit;
  F := TStringList.Create;
  try
    F.Values['Documents'] := Item.SubItems[0];
    F.Values['Deleted'] := Item.SubItems[1];
    F.Values['On disk'] := Item.SubItems[2];
    F.Values['Live data'] := Item.SubItems[3];
    FHost.Inspect(Item.Caption, F);
  finally
    F.Free;
  end;
end;

procedure TFbDatabasesPage.OpenClick(Sender: TObject);
begin
  if Selected <> '' then FHost.OpenDatabase(Selected);
end;

procedure TFbDatabasesPage.ReloadClick(Sender: TObject);
begin
  Reload;
end;

procedure TFbDatabasesPage.NewClick(Sender: TObject);
begin
  NewDatabase;
end;

procedure TFbDatabasesPage.DeleteClick(Sender: TObject);
begin
  if Selected = '' then
    FHost.Say('Select the database to delete first')
  else
    DeleteDatabase(Selected);
end;

procedure TFbDatabasesPage.NewDatabase;
var
  DbName, Why: string;
begin
  DbName := '';
  repeat
    if not InputQuery('New database',
      'Name (lowercase letters, digits and _ $ ( ) + - /, starting with a letter):', DbName) then
      Exit;
    DbName := Trim(DbName);
    if FbValidDbName(DbName, Why) then Break;
    MessageDlg('New database', 'That name cannot be used: ' + Why + '.', mtWarning, [mbOK], 0);
  until False;
  Ask('PUT', FbDbPath(DbName), @GotCreated);
end;

procedure TFbDatabasesPage.GotCreated(R: TFbRequest);
begin
  if R.Ok then
  begin
    FHost.Say('Created the database');
    FHost.DatabasesChanged;
    Reload;
  end
  else
    MessageDlg('New database', 'The server did not create it: ' + R.Error + '.', mtError,
      [mbOK], 0);
end;

procedure TFbDatabasesPage.DeleteDatabase(const ADb: string);
var
  Typed: string;
begin
  Typed := '';
  if not InputQuery('Delete database',
    Format('This deletes "%s" and every document and attachment in it. It cannot be undone.' +
    LineEnding + LineEnding + 'Type the name of the database to delete it:', [ADb]), Typed) then
    Exit;
  if Typed <> ADb then
  begin
    MessageDlg('Delete database', 'The name typed is not the database''s; nothing was deleted.',
      mtInformation, [mbOK], 0);
    Exit;
  end;
  Ask('DELETE', FbDbPath(ADb), @GotDeleted);
end;

procedure TFbDatabasesPage.GotDeleted(R: TFbRequest);
begin
  if R.Ok then
  begin
    FHost.Say('Deleted the database');
    FHost.DatabasesChanged;
    Reload;
  end
  else
    MessageDlg('Delete database', 'The server did not delete it: ' + R.Error + '.', mtError,
      [mbOK], 0);
end;

end.
