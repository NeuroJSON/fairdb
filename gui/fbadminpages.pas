{ FairBird - managing a database and a server.

  A database's Manage page:
  - Access: FairDB's levels (public, readers, members, admin only, open), who reads and who
    writes by name and role, who sees the usage counts; on CouchDB, its _security admins and
    members.
  - Changes: the database's changes as they happen (a longpoll feed kept open while the tab
    is followed), or since a time on FairDB (-2h, 2026-12-01).
  - Usage (FairDB): reads and writes, a daily chart, the most read documents.
  - Sizes (FairDB): the largest documents, as data and as stored.
  - Maintenance: compact the database and its views, clean up old view files.

  The server's pages: Replication (the replications the scheduler runs, and a form to start
  one), Active tasks (refreshed every two seconds while shown), Users (_users: add, change a
  password or roles, delete), Configuration (every setting; change one, add one, delete one).

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbadminpages;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Dialogs, LCLType,
  fpjson, fbpage, fbclient, fbapi, fbtheme, fbflat;

type
  TFbManagePage = class(TFbPage)
  private
    FDb: string;
    FInner: TPageControl;
    FAccessTab, FChangesTab, FUsageTab, FSizesTab, FMaintTab: TTabSheet;
    { access }
    FLevel, FStats: TComboBox;
    FReadNames, FReadRoles, FWriteNames, FWriteRoles: TEdit;
    FAccessNote: TLabel;
    FSecurity: TMemo;          // CouchDB: _security as JSON
    { changes }
    FChanges: TListView;
    FFollow: TCheckBox;
    FSince: TEdit;
    FLastSeq: string;
    FPolling: Boolean;
    { usage and sizes }
    FTotals, FTop, FSizes: TListView;
    FChart: TPaintBox;
    FDays: TStringList;
    FDayValues: specialize TArray<Int64>;
    FMaintInfo: TLabel;
    procedure InnerChange(Sender: TObject);
    procedure GotAccess(R: TFbRequest);
    procedure GotSecurity(R: TFbRequest);
    procedure GotSaved(R: TFbRequest);
    procedure SaveAccessClick(Sender: TObject);
    procedure GotChanges(R: TFbRequest);
    procedure GotPoll(R: TFbRequest);
    procedure FollowClick(Sender: TObject);
    procedure SinceKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure GotUsage(R: TFbRequest);
    procedure GotSizes(R: TFbRequest);
    procedure GotDone(R: TFbRequest);
    procedure GotInfo(R: TFbRequest);
    procedure ChartPaint(Sender: TObject);
    procedure CompactClick(Sender: TObject);
    procedure CompactViewsClick(Sender: TObject);
    procedure CleanupClick(Sender: TObject);
    procedure OpenTopDoc(Sender: TObject);
    procedure OpenSizeDoc(Sender: TObject);
    procedure OpenChangeDoc(Sender: TObject);
    procedure AddChanges(const C: TFbChanges; AAtTop: Boolean);
    procedure Poll;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
    destructor Destroy; override;
    procedure Reload; override;
    procedure Shown; override;
    { for the self-test }
    property Level: TComboBox read FLevel;
    property ReadNames: TEdit read FReadNames;
    property ChangeList: TListView read FChanges;
    property Follow: TCheckBox read FFollow;
    property Totals: TListView read FTotals;
    property Tabs: TPageControl read FInner;
    procedure SaveAccess;
  end;

  { A page that shows one table the server answers with, and acts on its rows. }
  TFbTablePage = class(TFbPage)
  protected
    FList: TListView;
    FTable: TFbTable;
    FInfo: TLabel;
    procedure GotTable(R: TFbRequest); virtual;
    function TableOf(AJson: TJSONData): TFbTable; virtual;
  public
    constructor CreatePage(AOwner: TPageControl; AHost: IFbHost; const AKey, ACaption: string);
      override;
    property List: TListView read FList;
    property Table: TFbTable read FTable;
  end;

  TFbReplicationPage = class(TFbTablePage)
  private
    FSource, FTarget, FSelector: TEdit;
    FContinuous, FCreate: TCheckBox;
    procedure StartClick(Sender: TObject);
    procedure StopClick(Sender: TObject);
    procedure RefreshClick(Sender: TObject);
    procedure GotStarted(R: TFbRequest);
    procedure GotDoc(R: TFbRequest);
    procedure GotStopped(R: TFbRequest);
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost);
    procedure Reload; override;
    { Starts a replication (what Start does with the form filled in). }
    procedure Replicate(const ASource, ATarget: string; AContinuous, ACreateTarget: Boolean);
  end;

  TFbTasksPage = class(TFbTablePage)
  private
    FTimer: TTimer;
    procedure Tick(Sender: TObject);
  protected
    function TableOf(AJson: TJSONData): TFbTable; override;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost);
    procedure Reload; override;
  end;

  TFbUsersPage = class(TFbTablePage)
  private
    procedure AddClick(Sender: TObject);
    procedure EditClick(Sender: TObject);
    procedure DeleteClick(Sender: TObject);
    procedure RefreshClick(Sender: TObject);
    procedure GotChanged(R: TFbRequest);
    procedure GotUserForEdit(R: TFbRequest);
    procedure GotUserForDelete(R: TFbRequest);
  protected
    function TableOf(AJson: TJSONData): TFbTable; override;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost);
    procedure Reload; override;
    { Adds a user without asking (what Add does once its questions are answered). }
    procedure AddUser(const AName, APassword, ARoles: string);
  end;

  TFbConfigPage = class(TFbTablePage)
  private
    FFilter: TEdit;
    FAll: TFbTable;
    procedure EditClick(Sender: TObject);
    procedure AddClick(Sender: TObject);
    procedure DeleteClick(Sender: TObject);
    procedure RefreshClick(Sender: TObject);
    procedure FilterChange(Sender: TObject);
    procedure GotChanged(R: TFbRequest);
    procedure Filter;
  protected
    function TableOf(AJson: TJSONData): TFbTable; override;
    procedure GotTable(R: TFbRequest); override;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost);
    procedure Reload; override;
    { Sets one setting (what Edit and Add do once asked). }
    procedure SetValue(const ASection, AKey, AValue: string);
  end;

implementation

const
  Levels: array[0..4] of string = ('public', 'readers', 'members', 'admin_only', 'open');
  LevelNames: array[0..4] of string = (
    'public: everyone reads; the writers below write',
    'readers: the readers below read; the writers below write',
    'members: the writers below read and write',
    'admin only: admins read and write',
    'open: everyone reads and writes');
  StatsLevels: array[0..2] of string = ('readers', 'public', 'admins');

{ ------------------------------------------------------------- the helpers -- }

function Field(AOwner: TComponent; AParent: TWinControl; const ACaption: string;
  var Y: Integer; AWidth: Integer = 360): TEdit;
var
  L: TLabel;
begin
  L := TLabel.Create(AOwner);
  L.Parent := AParent;
  L.Caption := ACaption;
  L.SetBounds(12, Y + 4, 150, 20);
  Result := TEdit.Create(AOwner);
  Result.Parent := AParent;
  Result.SetBounds(170, Y, AWidth, 26);
  Inc(Y, 34);
end;

function TabBar(AOwner: TComponent; AParent: TWinControl): TPanel;
begin
  Result := TPanel.Create(AOwner);
  Result.Parent := AParent;
  Result.Align := alTop;
  Result.Height := 38;
  Result.BevelOuter := bvNone;
  Result.ParentColor := True;
end;

function BarButton(AOwner: TComponent; ABar: TPanel; const ACaption: string;
  AClick: TNotifyEvent): TFbButton;
begin
  Result := TFbButton.Create(AOwner);
  Result.Parent := ABar;
  Result.Align := alLeft;
  Result.Left := 300 * ABar.ControlCount;
  Result.BorderSpacing.Left := 6;
  Result.BorderSpacing.Top := 5;
  Result.BorderSpacing.Bottom := 5;
  Result.AutoSize := True;
  Result.Constraints.MinWidth := 72;
  Result.Caption := ACaption;
  Result.OnClick := AClick;
end;

{ ------------------------------------------------------------ Manage page -- }

constructor TFbManagePage.CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
var
  Y, i: Integer;
  Bar: TPanel;
  L: TLabel;
  Split: TFbSplitter;
  B: TFbButton;
  Box: TPanel;
begin
  inherited CreatePage(AOwner, AHost, 'manage:' + ADb, 'Manage: ' + ADb);
  FDb := ADb;
  FDays := TStringList.Create;
  FInner := TPageControl.Create(Self);
  FInner.Parent := Self;
  FInner.Align := alClient;
  FInner.OnChange := @InnerChange;
  FBar.Visible := False;

  { access }
  FAccessTab := FInner.AddTabSheet;
  FAccessTab.Caption := 'Access';
  Box := TPanel.Create(Self);
  Box.Parent := FAccessTab;
  Box.Align := alClient;
  Box.BevelOuter := bvNone;
  Box.ParentColor := True;
  Y := 12;
  L := TLabel.Create(Self);
  L.Parent := Box;
  L.Caption := 'Level';
  L.SetBounds(12, Y + 4, 150, 20);
  FLevel := TComboBox.Create(Self);
  FLevel.Parent := Box;
  FLevel.Style := csDropDownList;
  FLevel.SetBounds(170, Y, 420, 28);
  for i := 0 to High(LevelNames) do FLevel.Items.Add(LevelNames[i]);
  Inc(Y, 36);
  FReadNames := Field(Self, Box, 'Readers (names)', Y);
  FReadRoles := Field(Self, Box, 'Readers (roles)', Y);
  FWriteNames := Field(Self, Box, 'Writers (names)', Y);
  FWriteRoles := Field(Self, Box, 'Writers (roles)', Y);
  FReadNames.TextHint := 'ann, bob';
  FReadRoles.TextHint := 'lab';
  L := TLabel.Create(Self);
  L.Parent := Box;
  L.Caption := 'Usage counts seen by';
  L.SetBounds(12, Y + 4, 150, 20);
  FStats := TComboBox.Create(Self);
  FStats.Parent := Box;
  FStats.Style := csDropDownList;
  FStats.SetBounds(170, Y, 200, 28);
  for i := 0 to High(StatsLevels) do FStats.Items.Add(StatsLevels[i]);
  Inc(Y, 40);
  B := TFbButton.Create(Self);
  B.Parent := Box;
  B.Caption := 'Save access';
  B.SetBounds(170, Y, 140, 30);
  B.OnClick := @SaveAccessClick;
  Inc(Y, 40);
  FAccessNote := TLabel.Create(Self);
  FAccessNote.Parent := Box;
  FAccessNote.SetBounds(12, Y, 640, 40);
  FAccessNote.AutoSize := False;
  FAccessNote.WordWrap := True;
  FAccessNote.Caption := 'Names and roles are separated by commas. Admins (server admins and ' +
    'the database''s own) always read and write.';
  Inc(Y, 44);
  FSecurity := TMemo.Create(Self);
  FSecurity.Parent := Box;
  FSecurity.SetBounds(12, Y, 640, 120);
  FSecurity.ReadOnly := True;
  FSecurity.ScrollBars := ssAutoBoth;

  { changes }
  FChangesTab := FInner.AddTabSheet;
  FChangesTab.Caption := 'Changes';
  Bar := TabBar(Self, FChangesTab);
  FFollow := TCheckBox.Create(Self);
  FFollow.Parent := Bar;
  FFollow.Align := alLeft;
  FFollow.BorderSpacing.Left := 8;
  FFollow.Caption := 'Follow (new changes appear as they happen)';
  FFollow.OnClick := @FollowClick;
  FSince := TEdit.Create(Self);
  FSince.Parent := Bar;
  FSince.Align := alLeft;
  FSince.Left := 1000;
  FSince.Width := 240;
  FSince.BorderSpacing.Left := 16;
  FSince.BorderSpacing.Top := 6;
  FSince.BorderSpacing.Bottom := 6;
  FSince.TextHint := 'since a time (FairDB): -2h, 2026-12-01';
  FSince.OnKeyDown := @SinceKey;
  FChanges := FbMakeList(Self, FChangesTab);
  FChanges.OnDblClick := @OpenChangeDoc;
  FbFillList(FChanges, Default(TFbTable));
  with FChanges.Columns.Add do
  begin
    Caption := 'Sequence';
    Width := 220;
  end;
  with FChanges.Columns.Add do
  begin
    Caption := 'Document';
    Width := 300;
  end;
  with FChanges.Columns.Add do
  begin
    Caption := 'Revision';
    Width := 260;
  end;
  with FChanges.Columns.Add do
  begin
    Caption := '';
    Width := 80;
  end;

  { usage }
  FUsageTab := FInner.AddTabSheet;
  FUsageTab.Caption := 'Usage';
  FTotals := FbMakeList(Self, FUsageTab);
  FTotals.Align := alLeft;
  FTotals.Width := 260;
  Split := TFbSplitter.Create(Self);
  Split.Parent := FUsageTab;
  Split.Align := alLeft;
  Split.Left := 270;
  FChart := TPaintBox.Create(Self);
  FChart.Parent := FUsageTab;
  FChart.Align := alTop;
  FChart.Height := 180;
  FChart.OnPaint := @ChartPaint;
  FTop := FbMakeList(Self, FUsageTab);
  FTop.OnDblClick := @OpenTopDoc;

  { sizes }
  FSizesTab := FInner.AddTabSheet;
  FSizesTab.Caption := 'Sizes';
  FSizes := FbMakeList(Self, FSizesTab);
  FSizes.OnDblClick := @OpenSizeDoc;

  { maintenance }
  FMaintTab := FInner.AddTabSheet;
  FMaintTab.Caption := 'Maintenance';
  Bar := TabBar(Self, FMaintTab);
  BarButton(Self, Bar, 'Compact the database', @CompactClick);
  BarButton(Self, Bar, 'Compact its views', @CompactViewsClick);
  BarButton(Self, Bar, 'Clean up old view files', @CleanupClick);
  FMaintInfo := TLabel.Create(Self);
  FMaintInfo.Parent := FMaintTab;
  FMaintInfo.Align := alClient;
  FMaintInfo.BorderSpacing.Around := 12;
  FMaintInfo.WordWrap := True;
  FInner.ActivePage := FAccessTab;
end;

destructor TFbManagePage.Destroy;
begin
  FDays.Free;
  inherited Destroy;
end;

procedure TFbManagePage.Reload;
begin
  if FHost.ServerInfo.IsFairDB then Ask('GET', FbDbPath(FDb) + '/_access', @GotAccess);
  Ask('GET', FbDbPath(FDb) + '/_security', @GotSecurity);
  InnerChange(nil);
end;

procedure TFbManagePage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Database'] := FDb;
    if FLevel.ItemIndex >= 0 then F.Values['Level'] := Levels[FLevel.ItemIndex];
    F.Values['Changes shown'] := IntToStr(FChanges.Items.Count);
    FHost.Inspect('Manage ' + FDb, F);
  finally
    F.Free;
  end;
end;

procedure TFbManagePage.InnerChange(Sender: TObject);
begin
  if FInner.ActivePage = FChangesTab then
  begin
    if FChanges.Items.Count = 0 then
      Ask('GET', FbDbPath(FDb) + '/_changes?descending=true&limit=100', @GotChanges);
  end
  else if FInner.ActivePage = FUsageTab then
  begin
    if FHost.ServerInfo.IsFairDB then
      Ask('GET', FbDbPath(FDb) + '/_stats?days=30&top=20', @GotUsage);
  end
  else if FInner.ActivePage = FSizesTab then
  begin
    if FHost.ServerInfo.IsFairDB then Ask('GET', FbDbPath(FDb) + '/_sizes?top=100', @GotSizes);
  end
  else if FInner.ActivePage = FMaintTab then
    Ask('GET', FbDbPath(FDb), @GotInfo);
end;

{ access }

procedure TFbManagePage.GotAccess(R: TFbRequest);
var
  A: TFbAccess;
  i: Integer;
begin
  if not R.Ok then Exit;
  A := FbParseAccess(R.Json);
  FLevel.ItemIndex := -1;
  for i := 0 to High(Levels) do
    if Levels[i] = A.Level then FLevel.ItemIndex := i;
  FReadNames.Text := A.ReadNames;
  FReadRoles.Text := A.ReadRoles;
  FWriteNames.Text := A.WriteNames;
  FWriteRoles.Text := A.WriteRoles;
  FStats.ItemIndex := FStats.Items.IndexOf(A.Stats);
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbManagePage.GotSecurity(R: TFbRequest);
begin
  if R.Ok and (R.Json <> nil) then
    FSecurity.Text := '_security: ' + R.Json.FormatJSON([], 2)
  else
    FSecurity.Text := '_security: ' + R.Error;
  if not FHost.ServerInfo.IsFairDB then
  begin
    { CouchDB has no levels: _security is what there is }
    FLevel.Enabled := False;
    FAccessNote.Caption := 'This server is not FairDB: access is CouchDB''s _security, ' +
      'shown below; edit it as the document _security of the database.';
  end;
end;

procedure TFbManagePage.SaveAccess;
var
  A: TFbAccess;
begin
  if FLevel.ItemIndex < 0 then
  begin
    FHost.Say('Choose a level first');
    Exit;
  end;
  A := Default(TFbAccess);
  A.Level := Levels[FLevel.ItemIndex];
  A.ReadNames := FReadNames.Text;
  A.ReadRoles := FReadRoles.Text;
  A.WriteNames := FWriteNames.Text;
  A.WriteRoles := FWriteRoles.Text;
  if FStats.ItemIndex >= 0 then A.Stats := StatsLevels[FStats.ItemIndex];
  Ask('PUT', FbDbPath(FDb) + '/_access', @GotSaved, FbAccessBody(A));
end;

procedure TFbManagePage.SaveAccessClick(Sender: TObject);
begin
  SaveAccess;
end;

procedure TFbManagePage.GotSaved(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Access', 'The server did not take it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say('Saved the access of ' + FDb);
  Reload;
end;

{ changes }

procedure TFbManagePage.AddChanges(const C: TFbChanges; AAtTop: Boolean);
var
  i: Integer;
  It: TListItem;
begin
  FChanges.Items.BeginUpdate;
  try
    for i := 0 to High(C) do
    begin
      if AAtTop then It := FChanges.Items.Insert(0) else It := FChanges.Items.Add;
      It.Caption := C[i].Seq;
      It.SubItems.Add(C[i].Id);
      It.SubItems.Add(C[i].Rev);
      if C[i].Deleted then It.SubItems.Add('deleted') else It.SubItems.Add('');
    end;
    while FChanges.Items.Count > 2000 do FChanges.Items.Delete(FChanges.Items.Count - 1);
  finally
    FChanges.Items.EndUpdate;
  end;
end;

procedure TFbManagePage.GotChanges(R: TFbRequest);
var
  C: TFbChanges;
  Last: string;
begin
  if not R.Ok then
  begin
    FHost.Say('Could not read the changes: ' + R.Error);
    Exit;
  end;
  C := FbParseChanges(R.Json, Last);
  FChanges.Items.Clear;
  AddChanges(C, False);
  { the feed goes on from the newest change, not from the oldest of these }
  if Length(C) > 0 then FLastSeq := C[0].Seq else FLastSeq := 'now';
end;

procedure TFbManagePage.Poll;
begin
  if FPolling or not FFollow.Checked then Exit;
  if FLastSeq = '' then FLastSeq := 'now';
  FPolling := True;
  { the server holds the request until there is a change or 20 seconds pass }
  Ask('GET', FbDbPath(FDb) + '/_changes?feed=longpoll&timeout=20000&limit=500&since=' +
    FbEncode(FLastSeq), @GotPoll);
end;

procedure TFbManagePage.GotPoll(R: TFbRequest);
var
  C: TFbChanges;
  Last: string;
  i: Integer;
  Rev: TFbChanges;
begin
  FPolling := False;
  if not R.Ok then
  begin
    FFollow.Checked := False;
    FHost.Say('Stopped following the changes: ' + R.Error);
    Exit;
  end;
  C := FbParseChanges(R.Json, Last);
  if Last <> '' then FLastSeq := Last;
  { newest at the top: the feed lists them oldest first }
  SetLength(Rev, Length(C));
  for i := 0 to High(C) do Rev[i] := C[High(C) - i];
  AddChanges(Rev, True);
  Poll;
end;

procedure TFbManagePage.FollowClick(Sender: TObject);
begin
  if FFollow.Checked then Poll;
end;

procedure TFbManagePage.SinceKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if AKey <> VK_RETURN then Exit;
  AKey := 0;
  if Trim(FSince.Text) = '' then
    Ask('GET', FbDbPath(FDb) + '/_changes?descending=true&limit=100', @GotChanges)
  else
    Ask('GET', FbDbPath(FDb) + '/_changes?limit=2000&since_time=' + FbEncode(Trim(FSince.Text)),
      @GotChanges);
end;

procedure TFbManagePage.OpenChangeDoc(Sender: TObject);
begin
  if (FChanges.Selected <> nil) and (FChanges.Selected.SubItems[2] = '') then
    FHost.OpenDocument(FDb, FChanges.Selected.SubItems[0]);
end;

{ usage, sizes }

procedure TFbManagePage.GotUsage(R: TFbRequest);
var
  T: TFbTable;
begin
  if not R.Ok then
  begin
    FHost.Say('Usage counts are not available: ' + R.Error);
    Exit;
  end;
  FbFillList(FTotals, FbUsageTotals(R.Json), 150, 90);
  T := FbUsageTop(R.Json);
  FbFillList(FTop, T, 280, 100);
  FbUsageDaily(R.Json, 'doc_reads', FDays, FDayValues);
  FChart.Invalidate;
end;

procedure TFbManagePage.ChartPaint(Sender: TObject);
var
  C: TCanvas;
  i, W, H, X, BarW: Integer;
  Peak: Int64;
  Ink, Accent: TColor;
begin
  C := FChart.Canvas;
  W := FChart.Width;
  H := FChart.Height;
  if FbCurrentTheme = ftSystem then
  begin
    Ink := clWindowText;
    Accent := clHighlight;
    C.Brush.Color := clWindow;
  end
  else
  begin
    Ink := FbText;
    Accent := FbAccent;
    C.Brush.Color := FbBlend(FbBase, FbText, 4);
  end;
  C.FillRect(0, 0, W, H);
  C.Font.Color := Ink;
  C.TextOut(8, 4, 'Document reads per day, last 30 days');
  if Length(FDayValues) = 0 then Exit;
  Peak := 1;
  for i := 0 to High(FDayValues) do
    if FDayValues[i] > Peak then Peak := FDayValues[i];
  BarW := (W - 20) div Length(FDayValues);
  if BarW < 2 then BarW := 2;
  C.Brush.Color := Accent;
  for i := 0 to High(FDayValues) do
  begin
    X := 10 + i * BarW;
    if FDayValues[i] > 0 then
      C.FillRect(X, H - 20 - Round((H - 50) * FDayValues[i] / Peak), X + BarW - 1, H - 20);
  end;
  C.Brush.Style := bsClear;
  C.TextOut(10, H - 18, FDays[0]);
  C.TextOut(W - 10 - C.TextWidth(FDays[FDays.Count - 1]), H - 18, FDays[FDays.Count - 1]);
  C.TextOut(W - 10 - C.TextWidth('max ' + IntToStr(Peak)), 4, 'max ' + IntToStr(Peak));
end;

procedure TFbManagePage.GotSizes(R: TFbRequest);
begin
  if not R.Ok then
  begin
    FHost.Say('Sizes are not available: ' + R.Error);
    Exit;
  end;
  FbFillList(FSizes, FbSizesTable(R.Json), 300, 100);
end;

procedure TFbManagePage.OpenTopDoc(Sender: TObject);
begin
  if FTop.Selected <> nil then FHost.OpenDocument(FDb, FTop.Selected.Caption);
end;

procedure TFbManagePage.OpenSizeDoc(Sender: TObject);
begin
  if FSizes.Selected <> nil then FHost.OpenDocument(FDb, FSizes.Selected.Caption);
end;

{ maintenance }

procedure TFbManagePage.GotInfo(R: TFbRequest);
var
  I: TFbDbInfo;
begin
  if not R.Ok then Exit;
  I := FbParseDbInfo(R.Json);
  FMaintInfo.Caption := Format('%s documents (%s deleted). The file is %s, of which %s is ' +
    'live data: compaction copies the live data into a new file and drops the rest.',
    [FbFormatCount(I.DocCount), FbFormatCount(I.DelCount), FbFormatBytes(I.FileSize),
    FbFormatBytes(I.ActiveSize)]);
end;

procedure TFbManagePage.GotDone(R: TFbRequest);
begin
  if R.Ok then FHost.Say('Started: Active tasks shows its progress')
  else MessageDlg('Maintenance', 'The server refused: ' + R.Error + '.', mtError, [mbOK], 0);
  Ask('GET', FbDbPath(FDb), @GotInfo);
end;

procedure TFbManagePage.CompactClick(Sender: TObject);
begin
  Ask('POST', FbDbPath(FDb) + '/_compact', @GotDone);
end;

procedure TFbManagePage.CompactViewsClick(Sender: TObject);
var
  Ddoc: string;
begin
  Ddoc := '';
  if not InputQuery('Compact views', 'The design document whose views to compact (its name, ' +
    'without _design/):', Ddoc) then Exit;
  if Trim(Ddoc) <> '' then
    Ask('POST', FbDbPath(FDb) + '/_compact/' + FbEncode(Trim(Ddoc)), @GotDone);
end;

procedure TFbManagePage.CleanupClick(Sender: TObject);
begin
  Ask('POST', FbDbPath(FDb) + '/_view_cleanup', @GotDone);
end;

{ ------------------------------------------------------------- table pages -- }

constructor TFbTablePage.CreatePage(AOwner: TPageControl; AHost: IFbHost;
  const AKey, ACaption: string);
begin
  inherited CreatePage(AOwner, AHost, AKey, ACaption);
  FInfo := TLabel.Create(Self);
  FInfo.Parent := Self;
  FInfo.Align := alBottom;
  FInfo.BorderSpacing.Around := 4;
  FList := FbMakeList(Self, Self);
end;

function TFbTablePage.TableOf(AJson: TJSONData): TFbTable;
begin
  Result := FbTable(AJson);
end;

procedure TFbTablePage.GotTable(R: TFbRequest);
begin
  if not R.Ok then
  begin
    FInfo.Caption := 'The server refused: ' + R.Error;
    Exit;
  end;
  FTable := TableOf(R.Json);
  FbFillList(FList, FTable);
  FInfo.Caption := Format('%d rows', [Length(FTable.Rows)]);
end;

{ replication }

constructor TFbReplicationPage.CreateFor(AOwner: TPageControl; AHost: IFbHost);
var
  Box: TPanel;
  Y: Integer;
  B: TFbButton;
begin
  inherited CreatePage(AOwner, AHost, 'replication', 'Replication');
  AddButton('Refresh', 'List the replications again', @RefreshClick);
  AddButton('Stop and remove...', 'Stop the selected replication and remove its document',
    @StopClick);
  Box := TPanel.Create(Self);
  Box.Parent := Self;
  Box.Align := alTop;
  Box.Top := FBar.Top + FBar.Height + 1;
  Box.Height := 186;
  Box.BevelOuter := bvNone;
  Box.ParentColor := True;
  Y := 8;
  FSource := Field(Self, Box, 'From', Y, 460);
  FSource.TextHint := 'a database here, or http://user:password@host:5984/db';
  FTarget := Field(Self, Box, 'To', Y, 460);
  FTarget.TextHint := 'a database here, or a URL';
  FSelector := Field(Self, Box, 'Only documents (optional)', Y, 460);
  FSelector.TextHint := 'a Mango selector: {"type": "scan"}';
  FContinuous := TCheckBox.Create(Self);
  FContinuous.Parent := Box;
  FContinuous.Caption := 'Continuous (keeps going as documents change)';
  FContinuous.SetBounds(170, Y, 320, 24);
  FCreate := TCheckBox.Create(Self);
  FCreate.Parent := Box;
  FCreate.Caption := 'Create the target';
  FCreate.SetBounds(500, Y, 200, 24);
  FCreate.Checked := True;
  Inc(Y, 30);
  B := TFbButton.Create(Self);
  B.Parent := Box;
  B.Caption := 'Start';
  B.SetBounds(170, Y, 120, 30);
  B.OnClick := @StartClick;
end;

procedure TFbReplicationPage.Reload;
begin
  Ask('GET', '/_scheduler/docs', @GotTable);
end;

procedure TFbReplicationPage.RefreshClick(Sender: TObject);
begin
  Reload;
end;

function Endpoint(AHost: IFbHost; const S: string): string;
var
  U: string;
  i: Integer;
begin
  { a database of this server is given as a URL with the window's credentials: the
    replicator runs on the server and has no session of its own }
  if Pos('://', S) > 0 then Exit(S);
  U := AHost.Client.BaseURL;
  if AHost.Client.User <> '' then
  begin
    i := Pos('://', U);
    U := Copy(U, 1, i + 2) + FbEncode(AHost.Client.User) + ':' +
      FbEncode(AHost.Client.Password) + '@' + Copy(U, i + 3, MaxInt);
  end;
  Result := U + FbDbPath(S);
end;

procedure TFbReplicationPage.Replicate(const ASource, ATarget: string;
  AContinuous, ACreateTarget: Boolean);
begin
  Ask('POST', '/_replicator', @GotStarted, FbReplicationDoc(Endpoint(FHost, ASource),
    Endpoint(FHost, ATarget), AContinuous, ACreateTarget, Trim(FSelector.Text)));
end;

procedure TFbReplicationPage.StartClick(Sender: TObject);
begin
  if (Trim(FSource.Text) = '') or (Trim(FTarget.Text) = '') then
  begin
    FHost.Say('Name where to replicate from and to');
    Exit;
  end;
  if Trim(FSelector.Text) <> '' then
    try
      GetJSON(FSelector.Text).Free;
    except
      MessageDlg('Replication', 'The selector is not valid JSON.', mtError, [mbOK], 0);
      Exit;
    end;
  Replicate(Trim(FSource.Text), Trim(FTarget.Text), FContinuous.Checked, FCreate.Checked);
end;

procedure TFbReplicationPage.GotStarted(R: TFbRequest);
begin
  if not R.Ok then
  begin
    if R.Status = 404 then
      MessageDlg('Replication', 'This server has no _replicator database yet: create it on ' +
        'the Databases page, then start the replication again.', mtInformation, [mbOK], 0)
    else
      MessageDlg('Replication', 'The server refused: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say('Started the replication');
  Reload;
end;

procedure TFbReplicationPage.StopClick(Sender: TObject);
var
  Id: string;
  i: Integer;
begin
  if FList.Selected = nil then Exit;
  Id := '';
  for i := 0 to High(FTable.Columns) do
    if (FTable.Columns[i] = 'doc_id') and (FList.Selected.Index <= High(FTable.Rows)) then
      Id := FTable.Rows[FList.Selected.Index][i];
  if Id = '' then Exit;
  if MessageDlg('Replication', Format('Stop the replication "%s" and remove its document?', [Id]),
    mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  Ask('GET', FbDocPath('_replicator', Id), @GotDoc);
end;

procedure TFbReplicationPage.GotDoc(R: TFbRequest);
begin
  if not R.Ok or (R.JsonObject = nil) then
  begin
    FHost.Say('Could not read the replication''s document: ' + R.Error);
    Exit;
  end;
  Ask('DELETE', FbDocPath('_replicator', R.JsonObject.Get('_id', '')) + '?rev=' +
    FbEncode(R.JsonObject.Get('_rev', '')), @GotStopped);
end;

procedure TFbReplicationPage.GotStopped(R: TFbRequest);
begin
  if R.Ok then FHost.Say('Stopped the replication')
  else FHost.Say('Could not stop it: ' + R.Error);
  Reload;
end;

{ active tasks }

constructor TFbTasksPage.CreateFor(AOwner: TPageControl; AHost: IFbHost);
begin
  inherited CreatePage(AOwner, AHost, 'tasks', 'Active tasks');
  FBar.Visible := False;
  FTimer := TTimer.Create(Self);
  FTimer.Interval := 2000;
  FTimer.OnTimer := @Tick;
end;

function TFbTasksPage.TableOf(AJson: TJSONData): TFbTable;
begin
  Result := FbTable(AJson, 10);
end;

procedure TFbTasksPage.Reload;
begin
  Ask('GET', '/_active_tasks', @GotTable);
end;

procedure TFbTasksPage.Tick(Sender: TObject);
begin
  { only while it is the page shown }
  if PageControl.ActivePage = Self then Reload;
end;

{ users }

constructor TFbUsersPage.CreateFor(AOwner: TPageControl; AHost: IFbHost);
begin
  inherited CreatePage(AOwner, AHost, 'users', 'Users');
  AddButton('Add user...', 'Make a user who can sign in', @AddClick);
  AddButton('Password and roles...', 'Change the selected user''s password or roles', @EditClick);
  AddButton('Delete...', 'Delete the selected user', @DeleteClick);
  AddButton('Refresh', 'List the users again', @RefreshClick);
end;

function TFbUsersPage.TableOf(AJson: TJSONData): TFbTable;
begin
  Result := FbUsersTable(AJson);
end;

procedure TFbUsersPage.Reload;
begin
  Ask('GET', '/_users/_all_docs?include_docs=true&startkey=' + FbEncode('"org.couchdb.user:"') +
    '&endkey=' + FbEncode('"org.couchdb.user;"'), @GotTable);
end;

procedure TFbUsersPage.RefreshClick(Sender: TObject);
begin
  Reload;
end;

procedure TFbUsersPage.AddUser(const AName, APassword, ARoles: string);
begin
  Ask('PUT', FbDocPath('_users', 'org.couchdb.user:' + AName), @GotChanged,
    FbUserDoc(AName, APassword, ARoles));
end;

procedure TFbUsersPage.AddClick(Sender: TObject);
var
  UName, Pw, Roles: string;
begin
  UName := '';
  Pw := '';
  Roles := '';
  if not InputQuery('Add user', 'Name:', UName) or (Trim(UName) = '') then Exit;
  if not InputQuery('Add user', 'Password:', True, Pw) or (Pw = '') then Exit;
  if not InputQuery('Add user', 'Roles (comma-separated, may be empty):', Roles) then Exit;
  AddUser(Trim(UName), Pw, Roles);
end;

procedure TFbUsersPage.EditClick(Sender: TObject);
begin
  if (FList.Selected = nil) or (FList.Selected.Index > High(FTable.Ids)) then Exit;
  Ask('GET', FbDocPath('_users', FTable.Ids[FList.Selected.Index]), @GotUserForEdit);
end;

procedure TFbUsersPage.GotUserForEdit(R: TFbRequest);
var
  Pw, Roles: string;
  O: TJSONObject;
begin
  O := R.JsonObject;
  if not R.Ok or (O = nil) then Exit;
  Pw := '';
  Roles := FList.Selected.SubItems[0];
  if not InputQuery('Change user', 'New password (empty keeps the one there is):', True, Pw) then
    Exit;
  if not InputQuery('Change user', 'Roles (comma-separated):', Roles) then Exit;
  O.Arrays['roles'] := FbNamesArray(Roles);
  if Pw <> '' then O.Strings['password'] := Pw;
  Ask('PUT', FbDocPath('_users', O.Get('_id', '')), @GotChanged, O.AsJSON);
end;

procedure TFbUsersPage.DeleteClick(Sender: TObject);
begin
  if (FList.Selected = nil) or (FList.Selected.Index > High(FTable.Ids)) then Exit;
  if MessageDlg('Delete user', Format('Delete the user "%s"?', [FList.Selected.Caption]),
    mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  Ask('GET', FbDocPath('_users', FTable.Ids[FList.Selected.Index]), @GotUserForDelete);
end;

procedure TFbUsersPage.GotUserForDelete(R: TFbRequest);
begin
  if not R.Ok or (R.JsonObject = nil) then Exit;
  Ask('DELETE', FbDocPath('_users', R.JsonObject.Get('_id', '')) + '?rev=' +
    FbEncode(R.JsonObject.Get('_rev', '')), @GotChanged);
end;

procedure TFbUsersPage.GotChanged(R: TFbRequest);
begin
  if not R.Ok then
    MessageDlg('Users', 'The server refused: ' + R.Error + '.', mtError, [mbOK], 0)
  else
    FHost.Say('Saved');
  Reload;
end;

{ configuration }

constructor TFbConfigPage.CreateFor(AOwner: TPageControl; AHost: IFbHost);
begin
  inherited CreatePage(AOwner, AHost, 'config', 'Configuration');
  AddButton('Change...', 'Change the selected setting (double click)', @EditClick);
  AddButton('Add...', 'Add a setting', @AddClick);
  AddButton('Delete...', 'Delete the selected setting', @DeleteClick);
  AddButton('Refresh', 'Read the settings again', @RefreshClick);
  FFilter := TEdit.Create(Self);
  AddToBar(FFilter);
  FFilter.Width := 220;
  FFilter.BorderSpacing.Left := 18;
  FFilter.TextHint := 'Filter sections and keys';
  FFilter.OnChange := @FilterChange;
  FList.OnDblClick := @EditClick;
end;

function TFbConfigPage.TableOf(AJson: TJSONData): TFbTable;
begin
  Result := FbConfigTable(AJson);
end;

procedure TFbConfigPage.Reload;
begin
  Ask('GET', '/_node/_local/_config', @GotTable);
end;

procedure TFbConfigPage.GotTable(R: TFbRequest);
begin
  inherited GotTable(R);
  FAll := FTable;
  Filter;
end;

procedure TFbConfigPage.Filter;
var
  T: TFbTable;
  i, n: Integer;
  Want: string;
begin
  Want := LowerCase(Trim(FFilter.Text));
  T := FAll;
  if Want <> '' then
  begin
    T.Rows := nil;
    SetLength(T.Rows, Length(FAll.Rows));
    n := 0;
    for i := 0 to High(FAll.Rows) do
      if Pos(Want, LowerCase(FAll.Rows[i][0] + ' ' + FAll.Rows[i][1])) > 0 then
      begin
        T.Rows[n] := FAll.Rows[i];
        Inc(n);
      end;
    SetLength(T.Rows, n);
  end;
  FTable := T;
  FbFillList(FList, T, 160, 220);
  FInfo.Caption := Format('%d settings', [Length(T.Rows)]);
end;

procedure TFbConfigPage.FilterChange(Sender: TObject);
begin
  Filter;
end;

procedure TFbConfigPage.RefreshClick(Sender: TObject);
begin
  Reload;
end;

procedure TFbConfigPage.SetValue(const ASection, AKey, AValue: string);
begin
  Ask('PUT', FbConfigPath(ASection, AKey), @GotChanged, FbJsonString(AValue));
end;

procedure TFbConfigPage.EditClick(Sender: TObject);
var
  V: string;
  Row: TStringArray;
begin
  if (FList.Selected = nil) or (FList.Selected.Index > High(FTable.Rows)) then Exit;
  Row := FTable.Rows[FList.Selected.Index];
  V := Row[2];
  if not InputQuery('Change setting', Format('[%s] %s =', [Row[0], Row[1]]), V) then Exit;
  SetValue(Row[0], Row[1], V);
end;

procedure TFbConfigPage.AddClick(Sender: TObject);
var
  Sec, KeyName, V: string;
begin
  Sec := '';
  KeyName := '';
  V := '';
  if not InputQuery('Add setting', 'Section:', Sec) or (Trim(Sec) = '') then Exit;
  if not InputQuery('Add setting', 'Key:', KeyName) or (Trim(KeyName) = '') then Exit;
  if not InputQuery('Add setting', 'Value:', V) then Exit;
  SetValue(Trim(Sec), Trim(KeyName), V);
end;

procedure TFbConfigPage.DeleteClick(Sender: TObject);
var
  Row: TStringArray;
begin
  if (FList.Selected = nil) or (FList.Selected.Index > High(FTable.Rows)) then Exit;
  Row := FTable.Rows[FList.Selected.Index];
  if MessageDlg('Delete setting', Format('Delete [%s] %s?', [Row[0], Row[1]]), mtConfirmation,
    [mbYes, mbNo], 0) <> mrYes then Exit;
  Ask('DELETE', FbConfigPath(Row[0], Row[1]), @GotChanged);
end;

procedure TFbConfigPage.GotChanged(R: TFbRequest);
begin
  if not R.Ok then
    MessageDlg('Configuration', 'The server refused: ' + R.Error + '.', mtError, [mbOK], 0)
  else
    FHost.Say('Saved (in the server''s local.ini)');
  Reload;
end;

end.
