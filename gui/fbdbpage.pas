{ FairBird - a database's page: its documents, a page at a time.

  The list is _all_docs, 100 rows at a time, asked for one more than shown so the page knows
  whether there is a next one.  Each page starts after the last id of the one before, so going
  forward through a million documents costs the same at the end as at the start; the starting
  ids of the pages seen are kept for going back.

  The filter is an id prefix: "sub-01/" lists one subject's documents, which in a database
  with FairDB's folders is a folder.  A double click opens a document.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbdbpage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, LCLType, Graphics, Dialogs,
  fpjson, fbpage, fbclient, fbapi, fbprefs, fbflat;

type
  TFbDatabasePage = class(TFbPage)
  private
    FDb: string;
    FFolder: string;          // 'sub-01/' on a folder's page, '' on the database's
    FInfo: TFbDbInfo;
    FPrefix: TEdit;
    FList: TListView;
    FWhere: TLabel;
    FPrevBtn, FNextBtn: TFbButton;
    FStarts: TStringArray;    // the first key of each page seen ('' for the first)
    FPage: Integer;
    FLastId: string;
    FHasMore: Boolean;
    FTotal: Int64;
    procedure GotInfo(R: TFbRequest);
    procedure GotRows(R: TFbRequest);
    procedure AskPage;
    procedure PrevClick(Sender: TObject);
    procedure NextClick(Sender: TObject);
    procedure ReloadClick(Sender: TObject);
    procedure OpenClick(Sender: TObject);
    procedure PrefixKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure ListKeyDown(Sender: TObject; var AKey: Word; Shift: TShiftState);
    procedure UpdateWhere;
    procedure NewClick(Sender: TObject);
    procedure QueryClick(Sender: TObject);
    procedure ManageClick(Sender: TObject);
    procedure DeleteDocsClick(Sender: TObject);
    procedure MoveFolderClick(Sender: TObject);
    procedure DeleteFolderClick(Sender: TObject);
    procedure GotBulkDeleted(R: TFbRequest);
    procedure GotFolderMoved(R: TFbRequest);
    procedure GotFolderDeleted(R: TFbRequest);
    function Prefix: string;
  public
    { The database's page, or with AFolder ('sub-01/') a page of the documents under it. }
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string;
      const AFolder: string = '');
    { Deletes the selected documents (asks first). }
    procedure DeleteSelected;
    procedure Reload; override;
    procedure Shown; override;
    { The rows shown (the self-test reads them). }
    property List: TListView read FList;
    property Db: string read FDb;
    property Folder: string read FFolder;
  end;

implementation

constructor TFbDatabasePage.CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb: string;
  const AFolder: string);
var
  Col: TListColumn;
begin
  if AFolder = '' then inherited CreatePage(AOwner, AHost, 'db:' + ADb, ADb)
  else inherited CreatePage(AOwner, AHost, 'folder:' + ADb + #0 + AFolder, ADb + ': ' + AFolder);
  FDb := ADb;
  FFolder := AFolder;
  AddButton('Open', 'Open the selected document (Enter)', @OpenClick);
  AddButton('New document', 'Write a new document in this database', @NewClick);
  AddButton('Delete...', 'Delete the selected documents (Delete)', @DeleteDocsClick);
  AddButton('Query...', 'Find documents: Mango, a view, search, aggregation', @QueryClick);
  AddButton('Manage...', 'Access, changes, usage, sizes, compaction', @ManageClick);
  if (FFolder <> '') and AHost.ServerInfo.IsFairDB then
  begin
    AddButton('Move folder...', 'Move every document under this folder to another', @MoveFolderClick);
    AddButton('Delete folder...', 'Delete every document under this folder', @DeleteFolderClick);
  end;
  FPrevBtn := AddButton('< Previous', 'The page before', @PrevClick);
  FNextBtn := AddButton('Next >', 'The next page', @NextClick);
  AddButton('Refresh', 'Read this page again (F5)', @ReloadClick);

  FPrefix := TEdit.Create(Self);
  AddToBar(FPrefix);
  FPrefix.BorderSpacing.Left := 18;
  FPrefix.Width := 220;
  FPrefix.TextHint := 'Ids starting with... (Enter)';
  FPrefix.OnKeyDown := @PrefixKey;

  FWhere := TLabel.Create(Self);
  AddToBar(FWhere);
  FWhere.Layout := tlCenter;
  FWhere.BorderSpacing.Left := 12;

  FList := TListView.Create(Self);
  FList.Parent := Self;
  FList.Align := alClient;
  FList.ViewStyle := vsReport;
  FList.ReadOnly := True;
  FList.RowSelect := True;
  FList.MultiSelect := True;
  FList.OnDblClick := @OpenClick;
  FList.OnKeyDown := @ListKeyDown;
  Col := FList.Columns.Add;
  Col.Caption := 'Document';
  Col.Width := 420;
  Col := FList.Columns.Add;
  Col.Caption := 'Revision';
  Col.Width := 320;

  SetLength(FStarts, 1);
  FStarts[0] := '';
end;

procedure TFbDatabasePage.Reload;
begin
  Ask('GET', FbDbPath(FDb), @GotInfo);
  AskPage;
end;

procedure TFbDatabasePage.Shown;
var
  F: TStringList;
begin
  if not FInfo.Valid then Exit;
  F := TStringList.Create;
  try
    F.Values['Documents'] := FbFormatCount(FInfo.DocCount);
    F.Values['Deleted'] := FbFormatCount(FInfo.DelCount);
    F.Values['On disk'] := FbFormatBytes(FInfo.FileSize);
    F.Values['Live data'] := FbFormatBytes(FInfo.ActiveSize);
    F.Values['Update seq'] := Copy(FInfo.UpdateSeq, 1, 24);
    FHost.Inspect(FDb, F);
  finally
    F.Free;
  end;
end;

procedure TFbDatabasePage.GotInfo(R: TFbRequest);
begin
  if not R.Ok then
  begin
    FHost.Say(Format('Could not read "%s": %s', [FDb, R.Error]));
    Exit;
  end;
  FInfo := FbParseDbInfo(R.Json);
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbDatabasePage.AskPage;
begin
  { one more than shown, to know whether there is a next page; a page after the first
    starts at the last id of the one before, which it skips }
  Ask('GET', FbAllDocsPath(FDb, FStarts[FPage], FbPreferences.PageSize + 1, Ord(FPage > 0),
    Prefix), @GotRows);
end;

procedure TFbDatabasePage.GotRows(R: TFbRequest);
var
  Rows: TFbDocRows;
  i, n: Integer;
  It: TListItem;
begin
  if not R.Ok then
  begin
    FHost.Say(Format('Could not list the documents of "%s": %s', [FDb, R.Error]));
    Exit;
  end;
  Rows := FbParseAllDocs(R.Json, FTotal);
  FHasMore := Length(Rows) > FbPreferences.PageSize;
  n := Length(Rows);
  if n > FbPreferences.PageSize then n := FbPreferences.PageSize;
  FList.Items.BeginUpdate;
  try
    FList.Items.Clear;
    for i := 0 to n - 1 do
    begin
      It := FList.Items.Add;
      It.Caption := Rows[i].Id;
      It.SubItems.Add(Rows[i].Rev);
    end;
  finally
    FList.Items.EndUpdate;
  end;
  if n > 0 then FLastId := Rows[n - 1].Id else FLastId := '';
  UpdateWhere;
end;

procedure TFbDatabasePage.UpdateWhere;
var
  First: Integer;
begin
  First := FPage * FbPreferences.PageSize + 1;
  if FList.Items.Count = 0 then
    FWhere.Caption := 'No documents'
  else if Prefix <> '' then
    FWhere.Caption := Format('%s to %s', [FbFormatCount(First),
      FbFormatCount(First + FList.Items.Count - 1)])
  else
    FWhere.Caption := Format('%s to %s of %s', [FbFormatCount(First),
      FbFormatCount(First + FList.Items.Count - 1), FbFormatCount(FTotal)]);
  FPrevBtn.Enabled := FPage > 0;
  FNextBtn.Enabled := FHasMore;
end;

procedure TFbDatabasePage.PrevClick(Sender: TObject);
begin
  if FPage = 0 then Exit;
  Dec(FPage);
  SetLength(FStarts, FPage + 1);
  AskPage;
end;

procedure TFbDatabasePage.NextClick(Sender: TObject);
begin
  if not FHasMore or (FLastId = '') then Exit;
  Inc(FPage);
  SetLength(FStarts, FPage + 1);
  FStarts[FPage] := FLastId;
  AskPage;
end;

procedure TFbDatabasePage.ReloadClick(Sender: TObject);
begin
  Reload;
end;

procedure TFbDatabasePage.OpenClick(Sender: TObject);
begin
  if FList.Selected <> nil then FHost.OpenDocument(FDb, FList.Selected.Caption);
end;

procedure TFbDatabasePage.PrefixKey(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if AKey <> VK_RETURN then Exit;
  AKey := 0;
  FPage := 0;
  SetLength(FStarts, 1);
  FStarts[0] := '';
  AskPage;
end;

procedure TFbDatabasePage.ListKeyDown(Sender: TObject; var AKey: Word; Shift: TShiftState);
begin
  if AKey = VK_RETURN then
  begin
    OpenClick(Sender);
    AKey := 0;
  end
  else if AKey = VK_DELETE then
  begin
    DeleteSelected;
    AKey := 0;
  end;
end;

function TFbDatabasePage.Prefix: string;
begin
  Result := FFolder + Trim(FPrefix.Text);
end;

procedure TFbDatabasePage.ManageClick(Sender: TObject);
begin
  FHost.OpenManage(FDb);
end;

procedure TFbDatabasePage.QueryClick(Sender: TObject);
begin
  FHost.OpenQuery(FDb, '', '');
end;

procedure TFbDatabasePage.NewClick(Sender: TObject);
begin
  FHost.NewDocument(FDb);
end;

procedure TFbDatabasePage.DeleteDocsClick(Sender: TObject);
begin
  DeleteSelected;
end;

procedure TFbDatabasePage.DeleteSelected;
var
  Body: TJSONObject;
  Docs: TJSONArray;
  i, n: Integer;
begin
  n := FList.SelCount;
  if n = 0 then
  begin
    FHost.Say('Select the documents to delete first');
    Exit;
  end;
  if MessageDlg('Delete', Format('Delete the %d selected document(s) from "%s"?', [n, FDb]),
    mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  Body := TJSONObject.Create;
  Docs := TJSONArray.Create;
  Body.Add('docs', Docs);
  try
    for i := 0 to FList.Items.Count - 1 do
      if FList.Items[i].Selected then
        Docs.Add(TJSONObject.Create(['_id', FList.Items[i].Caption,
          '_rev', FList.Items[i].SubItems[0], '_deleted', True]));
    Ask('POST', FbDbPath(FDb) + '/_bulk_docs', @GotBulkDeleted, Body.AsJSON);
  finally
    Body.Free;
  end;
end;

procedure TFbDatabasePage.GotBulkDeleted(R: TFbRequest);
var
  A: TJSONArray;
  i, Bad: Integer;
begin
  if not R.Ok then
  begin
    MessageDlg('Delete', 'The server did not delete them: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  Bad := 0;
  A := R.JsonArray;
  if A <> nil then
    for i := 0 to A.Count - 1 do
      if (A[i] is TJSONObject) and (TJSONObject(A[i]).Find('error') <> nil) then Inc(Bad);
  if Bad = 0 then FHost.Say('Deleted')
  else FHost.Say(Format('%d could not be deleted (changed meanwhile?)', [Bad]));
  FHost.DocumentsChanged(FDb);
end;

procedure TFbDatabasePage.MoveFolderClick(Sender: TObject);
var
  Target: string;
begin
  Target := FFolder;
  if not InputQuery('Move folder', Format('Move every document under "%s" to the folder:',
    [FFolder]), Target) then Exit;
  Target := Trim(Target);
  if (Target = '') or (Target = FFolder) then Exit;
  while (Target <> '') and (Target[Length(Target)] = '/') do SetLength(Target, Length(Target) - 1);
  Ask('POST', FbTreePath(FDb, FFolder), @GotFolderMoved, '{"move_to":' + FbJsonString(Target) + '}');
end;

procedure TFbDatabasePage.GotFolderMoved(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Move folder', 'The server did not move it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say('Moved the folder');
  FHost.DocumentsChanged(FDb);
end;

procedure TFbDatabasePage.DeleteFolderClick(Sender: TObject);
var
  Typed: string;
begin
  Typed := '';
  if not InputQuery('Delete folder', Format('This deletes every document under "%s". ' +
    'Type the folder''s name to delete it:', [FFolder]), Typed) then Exit;
  if (Typed <> FFolder) and (Typed + '/' <> FFolder) then
  begin
    MessageDlg('Delete folder', 'The name typed is not the folder''s; nothing was deleted.',
      mtInformation, [mbOK], 0);
    Exit;
  end;
  Ask('DELETE', FbTreePath(FDb, FFolder) + '?recursive=true', @GotFolderDeleted);
end;

procedure TFbDatabasePage.GotFolderDeleted(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Delete folder', 'The server did not delete it: ' + R.Error + '.', mtError,
      [mbOK], 0);
    Exit;
  end;
  FHost.Say('Deleted the folder');
  FHost.DocumentsChanged(FDb);
end;

end.
