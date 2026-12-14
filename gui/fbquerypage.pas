{ FairBird - the Query page: ask a database for documents, four ways.

  - Mango: a _find selector, typed as JSON; Explain shows the plan (which index, and a
    warning when none fits), and Indexes lists, makes and deletes the indexes.
  - View: a design document's view, with its query parameters (limit, key, group...).
  - Search: FairDB's full-text search of a view's rows (_search?q=).
  - Aggregate: FairDB's MongoDB-style pipeline (_aggregate).

  The answer comes back as a table (the documents' keys as columns, or a view's key, value
  and id) and as the JSON itself.  Mango pages on with its bookmark.  Results export as JSON
  or CSV; a double click opens the document a row is.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbquerypage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Dialogs, LCLType,
  fpjson, jsonparser, SynEdit, fbpage, fbclient, fbapi, fbjsonsyn, fbtheme, fbflat;

type
  TFbQueryMode = (qmMango, qmView, qmSearch, qmAggregate);

  TFbQueryPage = class(TFbPage)
  private
    FDb: string;
    FMode: TComboBox;
    FTop: TPanel;
    FQuery: TSynEdit;
    FQuerySyn, FJsonSyn: TFbJsonSyn;
    FViewBox: TPanel;
    FDdoc, FView: TComboBox;
    FParams: TEdit;
    FInner: TPageControl;
    FTableTab, FJsonTab: TTabSheet;
    FTable: TListView;
    FJson: TSynEdit;
    FInfo: TLabel;
    FExplainBtn, FIndexBtn, FNextBtn, FDesignBtn: TFbButton;
    FDesigns: TFbDesignDocs;
    FBookmark: string;
    FLast: TFbTable;
    FLastJson: string;
    FStarted: QWord;
    FWanted: string;          // ddoc/view to select once the design docs are known
    procedure ModeChange(Sender: TObject);
    procedure DdocChange(Sender: TObject);
    procedure RunClick(Sender: TObject);
    procedure ExplainClick(Sender: TObject);
    procedure IndexClick(Sender: TObject);
    procedure NextClick(Sender: TObject);
    procedure ExportClick(Sender: TObject);
    procedure DesignClick(Sender: TObject);
    procedure OpenRow(Sender: TObject);
    procedure TableKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure QueryKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure GotDesigns(R: TFbRequest);
    procedure GotResult(R: TFbRequest);
    procedure GotExplain(R: TFbRequest);
    procedure ShowTable(const T: TFbTable);
    procedure Ask2(AMore: Boolean);
    function Mode: TFbQueryMode;
    function ViewPath: string;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
    procedure Reload; override;
    procedure Shown; override;
    { Runs the query as it stands (F9). }
    procedure Run;
    { Switches to a view of ADdoc ('_design/x') and AView. }
    procedure UseView(const ADdoc, AView: string);
    procedure ApplyTheme;
    property Db: string read FDb;
    property QueryText: TSynEdit read FQuery;
    property ModeBox: TComboBox read FMode;
    property Params: TEdit read FParams;
    property Table: TListView read FTable;
    property LastTable: TFbTable read FLast;
    property Bookmark: string read FBookmark;
    property ResultInfo: TLabel read FInfo;
  end;

implementation

const
  ModeNames: array[TFbQueryMode] of string =
    ('Mango (_find)', 'View', 'Search (FairDB)', 'Aggregate (FairDB)');
  MangoStart = '{' + LineEnding + '  "selector": {},' + LineEnding + '  "limit": 25' +
    LineEnding + '}';
  AggregateStart = '{' + LineEnding + '  "pipeline": [' + LineEnding +
    '    {"$match": {}},' + LineEnding + '    {"$limit": 25}' + LineEnding + '  ]' +
    LineEnding + '}';

{ ------------------------------------------------------------------ indexes -- }

type
  { The indexes of a database: listed, made and deleted, in a dialog of its own. }
  TFbIndexDialog = class(TForm)
  public
    Host: IFbHost;
    Db: string;
    List: TListView;
    Fields, IndexName: TEdit;
    procedure GotList(R: TFbRequest);
    procedure GotChange(R: TFbRequest);
    procedure AddClick(Sender: TObject);
    procedure DelClick(Sender: TObject);
    procedure Refresh;
    destructor Destroy; override;
  end;

destructor TFbIndexDialog.Destroy;
begin
  Host.Client.Forget(Self);
  inherited Destroy;
end;

procedure TFbIndexDialog.Refresh;
begin
  Host.Client.Ask('GET', FbDbPath(Db) + '/_index', Self, @GotList);
end;

procedure TFbIndexDialog.GotList(R: TFbRequest);
var
  A: TJSONData;
  O: TJSONObject;
  i: Integer;
  It: TListItem;
begin
  List.Items.Clear;
  if not R.Ok or (R.JsonObject = nil) then Exit;
  A := R.JsonObject.Find('indexes');
  if not (A is TJSONArray) then Exit;
  for i := 0 to TJSONArray(A).Count - 1 do
  begin
    if not (TJSONArray(A)[i] is TJSONObject) then Continue;
    O := TJSONObject(TJSONArray(A)[i]);
    It := List.Items.Add;
    It.Caption := O.Get('name', '');
    It.SubItems.Add(O.Get('type', ''));
    if O.Find('def') <> nil then It.SubItems.Add(O.Find('def').AsJSON) else It.SubItems.Add('');
    It.SubItems.Add(FbCellText(O.Find('ddoc')));
  end;
end;

procedure TFbIndexDialog.GotChange(R: TFbRequest);
begin
  if not R.Ok then
    MessageDlg('Indexes', 'The server refused: ' + R.Error + '.', mtError, [mbOK], 0);
  Refresh;
end;

procedure TFbIndexDialog.AddClick(Sender: TObject);
var
  Parts: TStringArray;
  F: TJSONArray;
  Body: TJSONObject;
  i: Integer;
  Typed: string;
begin
  Typed := Fields.Text;
  Parts := Typed.Split([',']);
  F := TJSONArray.Create;
  for i := 0 to High(Parts) do
    if Trim(Parts[i]) <> '' then F.Add(Trim(Parts[i]));
  if F.Count = 0 then
  begin
    F.Free;
    MessageDlg('Indexes', 'Name the fields to index, separated by commas.', mtInformation,
      [mbOK], 0);
    Exit;
  end;
  Body := TJSONObject.Create(['index', TJSONObject.Create(['fields', F]), 'type', 'json']);
  try
    if Trim(IndexName.Text) <> '' then Body.Add('name', Trim(IndexName.Text));
    Host.Client.Ask('POST', FbDbPath(Db) + '/_index', Self, @GotChange, Body.AsJSON);
  finally
    Body.Free;
  end;
end;

procedure TFbIndexDialog.DelClick(Sender: TObject);
var
  It: TListItem;
  Ddoc: string;
begin
  It := List.Selected;
  if (It = nil) or (It.SubItems[0] = 'special') then Exit;
  Ddoc := It.SubItems[2];
  if Copy(Ddoc, 1, 8) = '_design/' then Delete(Ddoc, 1, 8);
  if MessageDlg('Indexes', Format('Delete the index "%s"?', [It.Caption]), mtConfirmation,
    [mbYes, mbNo], 0) <> mrYes then Exit;
  Host.Client.Ask('DELETE', FbDbPath(Db) + '/_index/' + FbEncode(Ddoc) + '/json/' +
    FbEncode(It.Caption), Self, @GotChange);
end;

procedure ShowIndexes(AOwner: TComponent; AHost: IFbHost; const ADb: string);
var
  F: TFbIndexDialog;
  Bar: TPanel;
  L: TLabel;
  B: TFbButton;
  Col: TListColumn;
begin
  F := TFbIndexDialog.CreateNew(AOwner);
  try
    F.Host := AHost;
    F.Db := ADb;
    F.Caption := 'Indexes of ' + ADb;
    F.Position := poOwnerFormCenter;
    F.Width := 760;
    F.Height := 420;
    Bar := TPanel.Create(F);
    Bar.Parent := F;
    Bar.Align := alBottom;
    Bar.Height := 44;
    Bar.BevelOuter := bvNone;
    L := TLabel.Create(F);
    L.Parent := Bar;
    L.Caption := 'Fields';
    L.SetBounds(10, 14, 50, 20);
    F.Fields := TEdit.Create(F);
    F.Fields.Parent := Bar;
    F.Fields.SetBounds(60, 9, 260, 26);
    F.Fields.TextHint := 'subject, age';
    L := TLabel.Create(F);
    L.Parent := Bar;
    L.Caption := 'Name';
    L.SetBounds(330, 14, 40, 20);
    F.IndexName := TEdit.Create(F);
    F.IndexName.Parent := Bar;
    F.IndexName.SetBounds(372, 9, 140, 26);
    F.IndexName.TextHint := 'optional';
    B := TFbButton.Create(F);
    B.Parent := Bar;
    B.Caption := 'New index';
    B.SetBounds(520, 8, 100, 28);
    B.OnClick := @F.AddClick;
    B := TFbButton.Create(F);
    B.Parent := Bar;
    B.Caption := 'Delete';
    B.SetBounds(628, 8, 100, 28);
    B.OnClick := @F.DelClick;
    F.List := TListView.Create(F);
    F.List.Parent := F;
    F.List.Align := alClient;
    F.List.ViewStyle := vsReport;
    F.List.ReadOnly := True;
    F.List.RowSelect := True;
    Col := F.List.Columns.Add;
    Col.Caption := 'Name';
    Col.Width := 160;
    Col := F.List.Columns.Add;
    Col.Caption := 'Type';
    Col.Width := 70;
    Col := F.List.Columns.Add;
    Col.Caption := 'Definition';
    Col.Width := 330;
    Col := F.List.Columns.Add;
    Col.Caption := 'Design document';
    Col.Width := 170;
    F.Refresh;
    F.ShowModal;
  finally
    F.Free;
  end;
end;

{ --------------------------------------------------------------------- page -- }

constructor TFbQueryPage.CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
var
  M: TFbQueryMode;
  L: TLabel;
  Split: TFbSplitter;
begin
  inherited CreatePage(AOwner, AHost, 'query:' + ADb, 'Query: ' + ADb);
  FDb := ADb;
  FMode := TComboBox.Create(Self);
  AddToBar(FMode);
  FMode.Style := csDropDownList;
  FMode.Width := 170;
  for M := Low(TFbQueryMode) to High(TFbQueryMode) do FMode.Items.Add(ModeNames[M]);
  FMode.ItemIndex := 0;
  FMode.OnChange := @ModeChange;
  AddButton('Run', 'Run the query (F9, or Ctrl+Enter in the query)', @RunClick);
  FExplainBtn := AddButton('Explain', 'How the server would answer: which index, if any',
    @ExplainClick);
  FIndexBtn := AddButton('Indexes...', 'List, make and delete Mango indexes', @IndexClick);
  FNextBtn := AddButton('Next page', 'The next page of results (Mango''s bookmark)', @NextClick);
  FDesignBtn := AddButton('Design document...', 'Edit the views of the design document',
    @DesignClick);
  AddButton('Export...', 'Save the results as JSON or CSV', @ExportClick);
  AddButton('Open', 'Open the document of the selected row (Enter)', @OpenRow);

  FTop := TPanel.Create(Self);
  FTop.Parent := Self;
  FTop.Align := alTop;
  FTop.Top := FBar.Top + FBar.Height + 1;
  FTop.Height := 170;
  FTop.BevelOuter := bvNone;

  FQuerySyn := TFbJsonSyn.Create(Self);
  FQuery := TSynEdit.Create(Self);
  FQuery.Parent := FTop;
  FQuery.Align := alClient;
  FQuery.Highlighter := FQuerySyn;
  FQuery.Font.Name := 'Monospace';
  {$IFDEF WINDOWS}
  FQuery.Font.Name := 'Consolas';
  {$ENDIF}
  {$IFDEF DARWIN}
  FQuery.Font.Name := 'Menlo';
  {$ENDIF}
  FQuery.Font.Height := -13;
  FQuery.Text := MangoStart;
  FQuery.OnKeyDown := @QueryKey;

  FViewBox := TPanel.Create(Self);
  FViewBox.Parent := FTop;
  FViewBox.Align := alTop;
  FViewBox.Height := 40;
  FViewBox.BevelOuter := bvNone;
  FViewBox.Visible := False;
  L := TLabel.Create(Self);
  L.Parent := FViewBox;
  L.Caption := 'Design document';
  L.SetBounds(8, 12, 120, 20);
  FDdoc := TComboBox.Create(Self);
  FDdoc.Parent := FViewBox;
  FDdoc.Style := csDropDownList;
  FDdoc.SetBounds(130, 7, 200, 28);
  FDdoc.OnChange := @DdocChange;
  L := TLabel.Create(Self);
  L.Parent := FViewBox;
  L.Caption := 'View';
  L.SetBounds(342, 12, 40, 20);
  FView := TComboBox.Create(Self);
  FView.Parent := FViewBox;
  FView.Style := csDropDownList;
  FView.SetBounds(384, 7, 180, 28);
  FParams := TEdit.Create(Self);
  FParams.Parent := FViewBox;
  FParams.SetBounds(576, 7, 360, 28);
  FParams.TextHint := 'limit=25&reduce=false   (Enter runs)';
  FParams.OnKeyDown := @QueryKey;

  Split := TFbSplitter.Create(Self);
  Split.Parent := Self;
  Split.Align := alTop;
  Split.Top := FTop.Top + FTop.Height + 1;

  FInfo := TLabel.Create(Self);
  FInfo.Parent := Self;
  FInfo.Align := alBottom;
  FInfo.BorderSpacing.Around := 4;

  FInner := TPageControl.Create(Self);
  FInner.Parent := Self;
  FInner.Align := alClient;
  FTableTab := FInner.AddTabSheet;
  FTableTab.Caption := 'Table';
  FJsonTab := FInner.AddTabSheet;
  FJsonTab.Caption := 'JSON';
  FTable := TListView.Create(Self);
  FTable.Parent := FTableTab;
  FTable.Align := alClient;
  FTable.ViewStyle := vsReport;
  FTable.ReadOnly := True;
  FTable.RowSelect := True;
  FTable.OnDblClick := @OpenRow;
  FTable.OnKeyDown := @TableKey;
  FJsonSyn := TFbJsonSyn.Create(Self);
  FJson := TSynEdit.Create(Self);
  FJson.Parent := FJsonTab;
  FJson.Align := alClient;
  FJson.ReadOnly := True;
  FJson.Highlighter := FJsonSyn;
  FJson.Font.Assign(FQuery.Font);
  ModeChange(nil);
  ApplyTheme;
end;

procedure TFbQueryPage.ApplyTheme;

  procedure Paint(E: TSynEdit; S: TFbJsonSyn);
  var
    i: Integer;
  begin
    if FbCurrentTheme = ftSystem then
    begin
      E.Color := clWindow;
      E.Font.Color := clWindowText;
      E.Gutter.Color := clBtnFace;
      S.Recolour(clWindow, clWindowText, clHighlight);
    end
    else
    begin
      E.Color := FbBlend(FbBase, FbText, 4);
      E.Font.Color := FbText;
      E.Gutter.Color := FbBase;
      S.Recolour(E.Color, FbText, FbAccent);
    end;
    E.LineHighlightColor.Background := clNone;
    for i := 0 to E.Gutter.Parts.Count - 1 do
    begin
      E.Gutter.Parts[i].MarkupInfo.Background := E.Gutter.Color;
      E.Gutter.Parts[i].MarkupInfo.Foreground := FbBlend(E.Gutter.Color, E.Font.Color, 55);
    end;
  end;

begin
  Paint(FQuery, FQuerySyn);
  Paint(FJson, FJsonSyn);
end;

function TFbQueryPage.Mode: TFbQueryMode;
begin
  Result := TFbQueryMode(FMode.ItemIndex);
end;

procedure TFbQueryPage.Reload;
begin
  Ask('GET', FbDesignDocsPath(FDb), @GotDesigns);
end;

procedure TFbQueryPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Database'] := FDb;
    F.Values['Mode'] := ModeNames[Mode];
    F.Values['Rows'] := IntToStr(Length(FLast.Rows));
    FHost.Inspect('Query', F);
  finally
    F.Free;
  end;
end;

procedure TFbQueryPage.GotDesigns(R: TFbRequest);
var
  i: Integer;
  Want, WantView: string;
begin
  if not R.Ok then Exit;
  FDesigns := FbParseDesignDocs(R.Json);
  { the view chosen stays chosen when the list is read again }
  Want := FDdoc.Text;
  WantView := FView.Text;
  if FWanted <> '' then
  begin
    Want := Copy(FWanted, 1, Pos('|', FWanted) - 1);
    WantView := Copy(FWanted, Pos('|', FWanted) + 1, MaxInt);
  end;
  FDdoc.Items.Clear;
  for i := 0 to High(FDesigns) do
    if Length(FDesigns[i].Views) > 0 then FDdoc.Items.Add(FDesigns[i].Id);
  FDdoc.ItemIndex := FDdoc.Items.IndexOf(Want);
  if (FDdoc.ItemIndex < 0) and (FDdoc.Items.Count > 0) then FDdoc.ItemIndex := 0;
  DdocChange(nil);
  if FView.Items.IndexOf(WantView) >= 0 then FView.ItemIndex := FView.Items.IndexOf(WantView);
  FWanted := '';
end;

procedure TFbQueryPage.DdocChange(Sender: TObject);
var
  i, j: Integer;
begin
  FView.Items.Clear;
  for i := 0 to High(FDesigns) do
    if FDesigns[i].Id = FDdoc.Text then
      for j := 0 to High(FDesigns[i].Views) do FView.Items.Add(FDesigns[i].Views[j]);
  if FView.Items.Count > 0 then FView.ItemIndex := 0;
end;

procedure TFbQueryPage.ModeChange(Sender: TObject);
var
  M: TFbQueryMode;
begin
  M := Mode;
  FViewBox.Visible := M in [qmView, qmSearch];
  FQuery.Visible := M in [qmMango, qmAggregate];
  if M in [qmView, qmSearch] then FTop.Height := 48 else FTop.Height := 170;
  FExplainBtn.Visible := M in [qmMango, qmAggregate];
  FIndexBtn.Visible := M = qmMango;
  FNextBtn.Visible := M = qmMango;
  FDesignBtn.Visible := M in [qmView, qmSearch];
  if M = qmSearch then FParams.TextHint := 'words to search for: subject:sub-01 AND age:[20 TO 30]'
  else FParams.TextHint := 'limit=25&reduce=false   (Enter runs)';
  if (M = qmAggregate) and (Pos('"pipeline"', FQuery.Text) = 0) then FQuery.Text := AggregateStart;
  if (M = qmMango) and (Pos('"selector"', FQuery.Text) = 0) then FQuery.Text := MangoStart;
  if (M in [qmView, qmSearch]) and (FDdoc.Items.Count = 0) then Reload;
end;

procedure TFbQueryPage.UseView(const ADdoc, AView: string);
begin
  FWanted := ADdoc + '|' + AView;
  FMode.ItemIndex := Ord(qmView);
  ModeChange(nil);
  Reload;
end;

function TFbQueryPage.ViewPath: string;
var
  D: string;
begin
  D := FDdoc.Text;
  if Copy(D, 1, 8) = '_design/' then Delete(D, 1, 8);
  Result := FbDbPath(FDb) + '/_design/' + FbEncode(D) + '/_view/' + FbEncode(FView.Text);
end;

procedure TFbQueryPage.Run;
begin
  FBookmark := '';
  Ask2(False);
end;

procedure TFbQueryPage.Ask2(AMore: Boolean);
var
  J: TJSONData;
  Q: string;
begin
  FStarted := GetTickCount64;
  case Mode of
    qmMango, qmAggregate:
    begin
      try
        J := GetJSON(FQuery.Text, True);
      except
        on E: Exception do
        begin
          MessageDlg('Query', 'The query is not valid JSON: ' + E.Message, mtError, [mbOK], 0);
          Exit;
        end;
      end;
      try
        if not (J is TJSONObject) then
        begin
          MessageDlg('Query', 'The query is a JSON object.', mtError, [mbOK], 0);
          Exit;
        end;
        if Mode = qmMango then
        begin
          if AMore and (FBookmark <> '') then TJSONObject(J).Strings['bookmark'] := FBookmark;
          if TJSONObject(J).Find('execution_stats') = nil then
            TJSONObject(J).Booleans['execution_stats'] := True;
          Ask('POST', FbDbPath(FDb) + '/_find', @GotResult, J.AsJSON);
        end
        else
          Ask('POST', FbDbPath(FDb) + '/_aggregate', @GotResult, J.AsJSON);
      finally
        J.Free;
      end;
    end;
    qmView:
    begin
      if FView.Text = '' then
      begin
        FHost.Say('This database has no views: write one in a design document first');
        Exit;
      end;
      Q := Trim(FParams.Text);
      if Q <> '' then Q := '?' + Q;
      Ask('GET', ViewPath + Q, @GotResult);
    end;
    qmSearch:
    begin
      if FView.Text = '' then Exit;
      Ask('GET', ViewPath + '/_search?q=' + FbEncode(Trim(FParams.Text)) + '&limit=100',
        @GotResult);
    end;
  end;
  FInfo.Caption := 'Running...';
end;

procedure TFbQueryPage.GotResult(R: TFbRequest);
var
  O: TJSONObject;
  Extra: string;
  S: TJSONObject;
begin
  if not R.Ok then
  begin
    FInfo.Caption := 'The server refused the query: ' + R.Error;
    FHost.Say(FInfo.Caption);
    Exit;
  end;
  FLastJson := R.Response;
  if R.Json <> nil then FJson.Text := R.Json.FormatJSON([], 2) else FJson.Text := R.Response;
  FLast := FbTable(R.Json);
  ShowTable(FLast);
  O := R.JsonObject;
  Extra := '';
  FBookmark := '';
  if O <> nil then
  begin
    FBookmark := O.Get('bookmark', '');
    if O.Find('warning') <> nil then Extra := Extra + '   ' + FbCellText(O.Find('warning'));
    if O.Find('total_rows') <> nil then
      Extra := Extra + Format('   of %s', [FbCellText(O.Find('total_rows'))]);
    if O.Find('execution_stats') is TJSONObject then
    begin
      S := TJSONObject(O.Find('execution_stats'));
      Extra := Extra + Format('   (%s documents examined)',
        [FbCellText(S.Find('total_docs_examined'))]);
    end;
  end;
  FNextBtn.Enabled := (FBookmark <> '') and (FBookmark <> 'nil') and (Length(FLast.Rows) > 0);
  FInfo.Caption := Format('%d rows in %d ms', [Length(FLast.Rows),
    GetTickCount64 - FStarted]) + Extra;
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbQueryPage.ShowTable(const T: TFbTable);
var
  i, j: Integer;
  Col: TListColumn;
  It: TListItem;
begin
  FTable.Items.BeginUpdate;
  try
    FTable.Items.Clear;
    FTable.Columns.Clear;
    for j := 0 to High(T.Columns) do
    begin
      Col := FTable.Columns.Add;
      Col.Caption := T.Columns[j];
      if j = 0 then Col.Width := 220 else Col.Width := 140;
    end;
    for i := 0 to High(T.Rows) do
    begin
      It := FTable.Items.Add;
      if Length(T.Rows[i]) = 0 then Continue;
      It.Caption := Copy(T.Rows[i][0], 1, 300);
      for j := 1 to High(T.Rows[i]) do It.SubItems.Add(Copy(T.Rows[i][j], 1, 300));
    end;
  finally
    FTable.Items.EndUpdate;
  end;
end;

procedure TFbQueryPage.ExplainClick(Sender: TObject);
var
  J: TJSONData;
begin
  try
    J := GetJSON(FQuery.Text, True);
  except
    Exit;
  end;
  try
    if Mode = qmMango then Ask('POST', FbDbPath(FDb) + '/_explain', @GotExplain, J.AsJSON)
    else Ask('POST', FbDbPath(FDb) + '/_aggregate/_explain', @GotExplain, J.AsJSON);
  finally
    J.Free;
  end;
end;

procedure TFbQueryPage.GotExplain(R: TFbRequest);
var
  Idx: TJSONObject;
begin
  if not R.Ok then
  begin
    FInfo.Caption := 'The server could not explain it: ' + R.Error;
    Exit;
  end;
  if R.Json <> nil then FJson.Text := R.Json.FormatJSON([], 2);
  FInner.ActivePage := FJsonTab;
  FInfo.Caption := 'The plan is in the JSON tab';
  if (R.JsonObject <> nil) and (R.JsonObject.Find('index') is TJSONObject) then
  begin
    Idx := TJSONObject(R.JsonObject.Find('index'));
    FInfo.Caption := Format('Answered from the index "%s" (%s)',
      [Idx.Get('name', ''), Idx.Get('type', '')]);
    if Idx.Get('type', '') = 'special' then
      FInfo.Caption := FInfo.Caption + ': no index fits, every document is read';
  end;
end;

procedure TFbQueryPage.IndexClick(Sender: TObject);
begin
  ShowIndexes(Self, FHost, FDb);
end;

procedure TFbQueryPage.NextClick(Sender: TObject);
begin
  if FBookmark <> '' then Ask2(True);
end;

procedure TFbQueryPage.ExportClick(Sender: TObject);
var
  D: TSaveDialog;
  L: TStringList;
begin
  if FLastJson = '' then
  begin
    FHost.Say('Run a query first');
    Exit;
  end;
  D := TSaveDialog.Create(Self);
  L := TStringList.Create;
  try
    D.Title := 'Save the results';
    D.Filter := 'CSV (*.csv)|*.csv|JSON (*.json)|*.json';
    D.DefaultExt := 'csv';
    D.FileName := 'results.csv';
    D.Options := D.Options + [ofOverwritePrompt];
    if not D.Execute then Exit;
    if LowerCase(ExtractFileExt(D.FileName)) = '.json' then L.Text := FJson.Text
    else L.Text := FbTableCsv(FLast);
    L.SaveToFile(D.FileName);
    FHost.Say('Saved ' + D.FileName);
  finally
    L.Free;
    D.Free;
  end;
end;

procedure TFbQueryPage.DesignClick(Sender: TObject);
begin
  if FDdoc.Text <> '' then FHost.OpenDesign(FDb, FDdoc.Text)
  else FHost.OpenDesign(FDb, '');
end;

procedure TFbQueryPage.OpenRow(Sender: TObject);
begin
  if (FTable.Selected = nil) or (FTable.Selected.Index > High(FLast.Ids)) then Exit;
  if FLast.Ids[FTable.Selected.Index] <> '' then
    FHost.OpenDocument(FDb, FLast.Ids[FTable.Selected.Index]);
end;

procedure TFbQueryPage.TableKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if AKey = VK_RETURN then
  begin
    OpenRow(Sender);
    AKey := 0;
  end;
end;

procedure TFbQueryPage.QueryKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if (AKey = VK_F9) or ((AKey = VK_RETURN) and ((ssCtrl in Shift) or (Sender = FParams))) then
  begin
    Run;
    AKey := 0;
  end;
end;

procedure TFbQueryPage.RunClick(Sender: TObject);
begin
  Run;
end;

end.
