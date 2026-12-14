{ FairBird - a document's page: edit it, its history, its conflicts and its attachments.

  Five tabs:
  - JSON: the document as text, indented and coloured, edited in place.  Save writes it as a
    new revision (Ctrl+S); a change made on the server meanwhile is a conflict, and the page
    offers to write over it.  Revert takes the edits back.
  - Tree: the same document as a tree, for finding a key in a large one.
  - Revisions: the history the server still holds; any revision can be shown, compared with
    the current text line by line, or restored (put back in the editor, to be saved).
  - Conflicts: revisions that replication left beside the winner; pick the one to keep, and
    the others are deleted in one request.
  - Attachments: upload (or drop files on the window), download, preview images and text,
    delete.

  A new document starts as a page with no id: Save asks the server to make it.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbdocpage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Clipbrd, Dialogs,
  fpjson, jsonparser, SynEdit, LCLIntf, fbpage, fbclient, fbapi, fbjsonsyn, fbtheme, fbflat;

type
  TFbDocumentPage = class(TFbPage)
  private
    FDb, FId, FRev: string;
    FSize: Integer;
    FLoaded: string;          // the text as last read or saved: whether it changed
    FSettingText: Boolean;
    FDirty: Boolean;
    FRevs: TFbRevInfos;
    FConflicts: TStringArray;
    FAtts: TFbAttachments;
    FInner: TPageControl;
    FJsonTab, FTreeTab, FRevTab, FConfTab, FAttTab: TTabSheet;
    FEdit: TSynEdit;
    FSyn, FSyn2, FSyn3: TFbJsonSyn;
    FTree: TTreeView;
    FNodeInfo: TStringList;   // per tree node that can be opened: kind=path#1value
    FRevList: TListView;
    FRevText: TSynEdit;
    FConfList: TListView;
    FConfText: TSynEdit;
    FConfShown: string;       // the revision shown in the conflicts tab
    FAttList: TListView;
    FPreviewImage: TImage;
    FPreviewText: TMemo;
    FUploads: TStringList;    // files still to upload, one after the other
    FDeleteBtn, FCloneBtn: TFbButton;
    procedure GotDoc(R: TFbRequest);
    procedure GotSaved(R: TFbRequest);
    procedure GotOverwriteRev(R: TFbRequest);
    procedure GotDeleted(R: TFbRequest);
    procedure GotCopied(R: TFbRequest);
    procedure GotUuid(R: TFbRequest);
    procedure GotRevision(R: TFbRequest);
    procedure GotConflictRev(R: TFbRequest);
    procedure GotResolved(R: TFbRequest);
    procedure GotUploaded(R: TFbRequest);
    procedure GotDownload(R: TFbRequest);
    procedure GotPreview(R: TFbRequest);
    procedure GotAttDeleted(R: TFbRequest);
    procedure EditChange(Sender: TObject);
    procedure InnerChange(Sender: TObject);
    procedure TreeDblClick(Sender: TObject);
    procedure SaveClick(Sender: TObject);
    procedure RevertClick(Sender: TObject);
    procedure CloneClick(Sender: TObject);
    procedure DeleteClick(Sender: TObject);
    procedure ReloadClick(Sender: TObject);
    procedure CopyClick(Sender: TObject);
    procedure RevShowClick(Sender: TObject);
    procedure RevCompareClick(Sender: TObject);
    procedure RevRestoreClick(Sender: TObject);
    procedure ConfSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
    procedure ConfKeepClick(Sender: TObject);
    procedure AttUploadClick(Sender: TObject);
    procedure AttDownloadClick(Sender: TObject);
    procedure AttDeleteClick(Sender: TObject);
    procedure AttSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
    procedure SetDirty(AValue: Boolean);
    procedure ShowText(const AText: string);
    procedure FillTree;
    procedure FillLists;
    procedure UploadNext;
    function MakeEditor(AParent: TWinControl; ASyn: TFbJsonSyn; AReadOnly: Boolean): TSynEdit;
    function SelectedAttachment: string;
    function GetDirty: Boolean;
    function TabBar(AParent: TWinControl): TPanel;
    function TabButton(ABar: TPanel; const ACaption: string; AClick: TNotifyEvent): TFbButton;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb, AId: string);
    { A page for a document not yet made: Save makes it. }
    constructor CreateNew(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
    destructor Destroy; override;
    procedure Reload; override;
    procedure Shown; override;
    function CanClose: Boolean; override;
    { Writes the editor's text as a new revision. }
    procedure Save;
    { Deletes the document (asks first). }
    procedure DeleteDocument;
    { Uploads AFiles as attachments, one after the other (dropped files come here). }
    procedure UploadFiles(AFiles: TStrings);
    { Keeps the leaf ARev and deletes every other one, the winner included when it is not
      ARev: the kept revision becomes the winner as it is, attachments and all (what "Keep
      the one shown" does). }
    procedure KeepRevision(const ARev: string);
    { Fills the Tree tab now (as switching to it does). }
    procedure ShowTree;
    { Colours the editors for the current theme. }
    procedure ApplyTheme;
    property Text: TSynEdit read FEdit;
    property Db: string read FDb;
    property Id: string read FId;
    property Rev: string read FRev;
    { Edits not saved: the text differs from what was read or saved (computed, so text set
      from code counts too, not only typing). }
    property Dirty: Boolean read GetDirty;
    property Attachments: TFbAttachments read FAtts;
    property Conflicts: TStringArray read FConflicts;
    property Revisions: TFbRevInfos read FRevs;
    property Tree: TTreeView read FTree;
  end;

implementation

var
  NewCount: Integer = 0;

{ ----------------------------------------------------------------- building -- }

function TFbDocumentPage.MakeEditor(AParent: TWinControl; ASyn: TFbJsonSyn;
  AReadOnly: Boolean): TSynEdit;
begin
  Result := TSynEdit.Create(Self);
  Result.Parent := AParent;
  Result.Align := alClient;
  Result.ReadOnly := AReadOnly;
  Result.Highlighter := ASyn;
  Result.Font.Name := 'Monospace';
  {$IFDEF WINDOWS}
  Result.Font.Name := 'Consolas';
  {$ENDIF}
  {$IFDEF DARWIN}
  Result.Font.Name := 'Menlo';
  {$ENDIF}
  Result.Font.Height := -13;
  Result.TabWidth := 2;
end;

function TFbDocumentPage.TabBar(AParent: TWinControl): TPanel;
begin
  Result := TPanel.Create(Self);
  Result.Parent := AParent;
  Result.Align := alTop;
  Result.Height := 36;
  Result.BevelOuter := bvNone;
  Result.ParentColor := True;
end;

function TFbDocumentPage.TabButton(ABar: TPanel; const ACaption: string;
  AClick: TNotifyEvent): TFbButton;
begin
  Result := TFbButton.Create(Self);
  Result.Parent := ABar;
  Result.Align := alLeft;
  Result.Left := 300 * ABar.ControlCount;
  Result.BorderSpacing.Left := 6;
  Result.BorderSpacing.Top := 4;
  Result.BorderSpacing.Bottom := 4;
  Result.AutoSize := True;
  Result.Constraints.MinWidth := 72;
  Result.Caption := ACaption;
  Result.OnClick := AClick;
end;

constructor TFbDocumentPage.CreateFor(AOwner: TPageControl; AHost: IFbHost;
  const ADb, AId: string);

  function SideList(ATab: TTabSheet; AWidth: Integer): TListView;
  var
    Split: TFbSplitter;
  begin
    Result := TListView.Create(Self);
    Result.Parent := ATab;
    Result.Align := alLeft;
    Result.Width := AWidth;
    Result.ViewStyle := vsReport;
    Result.ReadOnly := True;
    Result.RowSelect := True;
    Split := TFbSplitter.Create(Self);
    Split.Parent := ATab;
    Split.Align := alLeft;
    Split.Left := AWidth + 10;
  end;

  procedure Column(AList: TListView; const ACaption: string; AWidth: Integer;
    ARight: Boolean = False);
  var
    Col: TListColumn;
  begin
    Col := AList.Columns.Add;
    Col.Caption := ACaption;
    Col.Width := AWidth;
    if ARight then Col.Alignment := taRightJustify;
  end;

var
  Bar: TPanel;
begin
  if AId = '' then
  begin
    Inc(NewCount);
    inherited CreatePage(AOwner, AHost, Format('new:%s#%d', [ADb, NewCount]), 'New document');
  end
  else
    inherited CreatePage(AOwner, AHost, 'doc:' + ADb + #0 + AId, AId);
  FDb := ADb;
  FId := AId;
  FUploads := TStringList.Create;
  AddButton('Save', 'Save the document as a new revision (Ctrl+S)', @SaveClick);
  AddButton('Revert', 'Take back the edits not saved', @RevertClick);
  FCloneBtn := AddButton('Clone...', 'Copy the document, with its attachments, to a new id',
    @CloneClick);
  FDeleteBtn := AddButton('Delete...', 'Delete the document', @DeleteClick);
  AddButton('Refresh', 'Read the document again (F5)', @ReloadClick);
  AddButton('Copy JSON', 'Copy the document to the clipboard', @CopyClick);

  FInner := TPageControl.Create(Self);
  FInner.Parent := Self;
  FInner.Align := alClient;
  FInner.OnChange := @InnerChange;

  FJsonTab := FInner.AddTabSheet;
  FJsonTab.Caption := 'JSON';
  FSyn := TFbJsonSyn.Create(Self);
  FEdit := MakeEditor(FJsonTab, FSyn, False);
  FEdit.OnChange := @EditChange;

  FTreeTab := FInner.AddTabSheet;
  FTreeTab.Caption := 'Tree';
  FTree := TTreeView.Create(Self);
  FTree.Parent := FTreeTab;
  FTree.Align := alClient;
  FTree.ReadOnly := True;
  FTree.BorderStyle := bsNone;
  FTree.OnDblClick := @TreeDblClick;
  FTree.Hint := 'Double click an N-D array to view it, or a _DataLink_ to open it';
  FTree.ShowHint := True;
  FNodeInfo := TStringList.Create;

  FRevTab := FInner.AddTabSheet;
  FRevTab.Caption := 'Revisions';
  Bar := TabBar(FRevTab);
  TabButton(Bar, 'Show', @RevShowClick);
  TabButton(Bar, 'Compare with the editor', @RevCompareClick);
  TabButton(Bar, 'Restore into the editor', @RevRestoreClick);
  FRevList := SideList(FRevTab, 330);
  FRevList.OnDblClick := @RevShowClick;
  Column(FRevList, 'Revision', 230);
  Column(FRevList, 'Kept', 90);
  FSyn2 := TFbJsonSyn.Create(Self);
  FRevText := MakeEditor(FRevTab, FSyn2, True);

  FConfTab := FInner.AddTabSheet;
  FConfTab.Caption := 'Conflicts';
  Bar := TabBar(FConfTab);
  TabButton(Bar, 'Keep the one shown, delete the others', @ConfKeepClick);
  FConfList := SideList(FConfTab, 330);
  FConfList.OnSelectItem := @ConfSelect;
  Column(FConfList, 'Revision', 230);
  Column(FConfList, '', 90);
  FSyn3 := TFbJsonSyn.Create(Self);
  FConfText := MakeEditor(FConfTab, FSyn3, True);

  FAttTab := FInner.AddTabSheet;
  FAttTab.Caption := 'Attachments';
  Bar := TabBar(FAttTab);
  TabButton(Bar, 'Upload...', @AttUploadClick);
  TabButton(Bar, 'Download...', @AttDownloadClick);
  TabButton(Bar, 'Delete...', @AttDeleteClick);
  FAttList := SideList(FAttTab, 470);
  FAttList.OnSelectItem := @AttSelect;
  FAttList.Hint := 'Drop files on the window to upload them here';
  FAttList.ShowHint := True;
  Column(FAttList, 'File', 230);
  Column(FAttList, 'Type', 140);
  Column(FAttList, 'Size', 90, True);
  FPreviewImage := TImage.Create(Self);
  FPreviewImage.Parent := FAttTab;
  FPreviewImage.Align := alClient;
  FPreviewImage.Proportional := True;
  FPreviewImage.Stretch := True;
  FPreviewImage.Center := True;
  FPreviewText := TMemo.Create(Self);
  FPreviewText.Parent := FAttTab;
  FPreviewText.Align := alClient;
  FPreviewText.ReadOnly := True;
  FPreviewText.ScrollBars := ssAutoBoth;
  FPreviewText.Visible := False;

  FInner.ActivePage := FJsonTab;
  ApplyTheme;
end;

constructor TFbDocumentPage.CreateNew(AOwner: TPageControl; AHost: IFbHost; const ADb: string);
begin
  CreateFor(AOwner, AHost, ADb, '');
  FDeleteBtn.Enabled := False;
  FCloneBtn.Enabled := False;
  ShowText('{' + LineEnding + '  "_id" : ""' + LineEnding + '}');
  { an id to start from: one of the server's own uuids }
  Ask('GET', '/_uuids', @GotUuid);
end;

destructor TFbDocumentPage.Destroy;
begin
  FUploads.Free;
  FNodeInfo.Free;
  inherited Destroy;
end;

procedure TFbDocumentPage.ApplyTheme;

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
    { the gutter's parts carry colours of their own: a white and a black strip on a dark
      page otherwise }
    for i := 0 to E.Gutter.Parts.Count - 1 do
    begin
      E.Gutter.Parts[i].MarkupInfo.Background := E.Gutter.Color;
      E.Gutter.Parts[i].MarkupInfo.Foreground := FbBlend(E.Gutter.Color, E.Font.Color, 55);
    end;
  end;

begin
  Paint(FEdit, FSyn);
  Paint(FRevText, FSyn2);
  Paint(FConfText, FSyn3);
end;

{ ------------------------------------------------------------------ reading -- }

procedure TFbDocumentPage.Reload;
begin
  if FId = '' then Exit;
  Ask('GET', FbDocPath(FDb, FId) + '?revs_info=true&conflicts=true', @GotDoc);
end;

procedure TFbDocumentPage.ShowText(const AText: string);
begin
  FSettingText := True;
  try
    FEdit.Text := AText;
  finally
    FSettingText := False;
  end;
  FLoaded := FEdit.Text;
  SetDirty(False);
end;

procedure TFbDocumentPage.GotDoc(R: TFbRequest);
var
  O: TJSONObject;
begin
  if not R.Ok then
  begin
    FHost.Say(Format('Could not read "%s": %s', [FId, R.Error]));
    Exit;
  end;
  O := R.JsonObject;
  if O = nil then Exit;
  FSize := Length(R.Response);
  FRevs := FbParseRevsInfo(O);
  FConflicts := FbParseConflicts(O);
  FAtts := FbParseAttachments(O);
  FRev := O.Get('_rev', '');
  { the history and the conflicts were asked for alongside; they are not the document }
  if O.Find('_revs_info') <> nil then O.Delete('_revs_info');
  if O.Find('_conflicts') <> nil then O.Delete('_conflicts');
  if Dirty then
    { a refresh does not throw away edits: Save will say the server moved on }
    FHost.Say('The document changed on the server; your edits are kept (Revert drops them)')
  else
    ShowText(O.FormatJSON([], 2));
  FillLists;
  if FInner.ActivePage = FTreeTab then FillTree;
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbDocumentPage.FillLists;
var
  i: Integer;
  It: TListItem;
begin
  FRevList.Items.BeginUpdate;
  try
    FRevList.Items.Clear;
    for i := 0 to High(FRevs) do
    begin
      It := FRevList.Items.Add;
      It.Caption := FRevs[i].Rev;
      if FRevs[i].Status = 'available' then It.SubItems.Add('yes')
      else It.SubItems.Add(FRevs[i].Status);
    end;
  finally
    FRevList.Items.EndUpdate;
  end;

  FConfList.Items.BeginUpdate;
  try
    FConfList.Items.Clear;
    if Length(FConflicts) > 0 then
    begin
      It := FConfList.Items.Add;
      It.Caption := FRev;
      It.SubItems.Add('winning');
      for i := 0 to High(FConflicts) do
      begin
        It := FConfList.Items.Add;
        It.Caption := FConflicts[i];
        It.SubItems.Add('conflict');
      end;
    end;
  finally
    FConfList.Items.EndUpdate;
  end;
  if Length(FConflicts) > 0 then
    FConfTab.Caption := Format('Conflicts (%d)', [Length(FConflicts)])
  else
    FConfTab.Caption := 'Conflicts';

  FAttList.Items.BeginUpdate;
  try
    FAttList.Items.Clear;
    for i := 0 to High(FAtts) do
    begin
      It := FAttList.Items.Add;
      It.Caption := FAtts[i].Name;
      It.SubItems.Add(FAtts[i].ContentType);
      It.SubItems.Add(FbFormatBytes(FAtts[i].Length));
    end;
  finally
    FAttList.Items.EndUpdate;
  end;
  if Length(FAtts) > 0 then FAttTab.Caption := Format('Attachments (%d)', [Length(FAtts)])
  else FAttTab.Caption := 'Attachments';
end;

procedure TFbDocumentPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Database'] := FDb;
    if FId = '' then F.Values['State'] := 'not saved yet'
    else
    begin
      F.Values['Revision'] := FRev;
      F.Values['Size'] := FbFormatBytes(FSize);
      F.Values['Revisions kept'] := IntToStr(Length(FRevs));
      F.Values['Conflicts'] := IntToStr(Length(FConflicts));
      F.Values['Attachments'] := IntToStr(Length(FAtts));
    end;
    if Dirty then F.Values['Edits'] := 'not saved';
    if FId = '' then FHost.Inspect('New document', F) else FHost.Inspect(FId, F);
  finally
    F.Free;
  end;
end;

{ ------------------------------------------------------------------ editing -- }

procedure TFbDocumentPage.SetDirty(AValue: Boolean);
var
  Base: string;
begin
  FDirty := AValue;
  if FId = '' then Base := 'New document' else Base := FId;
  if FDirty then Caption := '* ' + Base else Caption := Base;
end;

function TFbDocumentPage.GetDirty: Boolean;
begin
  Result := FEdit.Text <> FLoaded;
end;

procedure TFbDocumentPage.EditChange(Sender: TObject);
begin
  if FSettingText then Exit;
  SetDirty(FEdit.Text <> FLoaded);
end;

function TFbDocumentPage.CanClose: Boolean;
begin
  Result := not Dirty or (MessageDlg('Close', Format('"%s" has edits that are not saved. ' +
    'Close it and lose them?', [Caption]), mtConfirmation, [mbYes, mbNo], 0) = mrYes);
end;

procedure TFbDocumentPage.InnerChange(Sender: TObject);
begin
  if FInner.ActivePage = FTreeTab then FillTree;
end;

procedure TFbDocumentPage.ShowTree;
begin
  FillTree;
end;

procedure TFbDocumentPage.TreeDblClick(Sender: TObject);
var
  i: Integer;
  Kind, Path, Value: string;
begin
  if (FTree.Selected = nil) or (FTree.Selected.Data = nil) then Exit;
  i := Integer(PtrUInt(FTree.Selected.Data)) - 1;
  if (i < 0) or (i >= FNodeInfo.Count) then Exit;
  Kind := FNodeInfo.Names[i];
  Value := FNodeInfo.ValueFromIndex[i];
  Path := Copy(Value, 1, Pos(#1, Value) - 1);
  Delete(Value, 1, Pos(#1, Value));
  if Kind = 'array' then FHost.OpenArray(FDb, FId, Path, Value)
  else if Kind = 'link' then OpenURL(Value);
end;

procedure TFbDocumentPage.FillTree;

{ what a node can open: the kind, its path, its value }
  procedure Remember(ANode: TTreeNode; const AKind, APath, AValue: string);
  begin
    FNodeInfo.Add(AKind + '=' + APath + #1 + AValue);
    ANode.Data := Pointer(PtrUInt(FNodeInfo.Count));
  end;

  procedure AddValue(AParent: TTreeNode; const AName, APath: string; AValue: TJSONData);
  var
    Node: TTreeNode;
    i: Integer;
  begin
    if AValue.JSONType = jtObject then
    begin
      { a JData array is shown as what it is, not as its encoded parts }
      if (TJSONObject(AValue).Find('_ArrayType_') <> nil) and
        (TJSONObject(AValue).Find('_ArraySize_') <> nil) then
      begin
        Node := FTree.Items.AddChild(AParent, Format('%s: N-D array, %s %s (double click to view)',
          [AName, TJSONObject(AValue).Find('_ArrayType_').AsString,
          TJSONObject(AValue).Find('_ArraySize_').AsJSON]));
        Remember(Node, 'array', APath, AValue.AsJSON);
        Exit;
      end;
      Node := FTree.Items.AddChild(AParent, Format('%s {%d}', [AName, TJSONObject(AValue).Count]));
      for i := 0 to TJSONObject(AValue).Count - 1 do
        AddValue(Node, TJSONObject(AValue).Names[i], APath + '.' + TJSONObject(AValue).Names[i],
          TJSONObject(AValue).Items[i]);
    end
    else if AValue.JSONType = jtArray then
    begin
      Node := FTree.Items.AddChild(AParent, Format('%s [%d]', [AName, TJSONArray(AValue).Count]));
      for i := 0 to TJSONArray(AValue).Count - 1 do
      begin
        if i >= 2000 then
        begin
          FTree.Items.AddChild(Node, Format('... %d more', [TJSONArray(AValue).Count - i]));
          Break;
        end;
        AddValue(Node, IntToStr(i), APath + '[' + IntToStr(i) + ']', TJSONArray(AValue).Items[i]);
      end;
    end
    else
    begin
      Node := FTree.Items.AddChild(AParent, AName + ': ' + AValue.AsJSON);
      { a _DataLink_ opens where it points }
      if (AValue.JSONType = jtString) and (AName = '_DataLink_') and
        (Pos('://', AValue.AsString) > 0) then
      begin
        Node.Text := Node.Text + ' (double click to open)';
        Remember(Node, 'link', APath, AValue.AsString);
      end;
    end;
  end;

var
  J: TJSONData;
  Root: TTreeNode;
begin
  FTree.Items.BeginUpdate;
  try
    FTree.Items.Clear;
    FNodeInfo.Clear;
    try
      J := GetJSON(FEdit.Text, True);
    except
      on E: Exception do
      begin
        FTree.Items.Add(nil, 'The text is not valid JSON: ' + E.Message);
        Exit;
      end;
    end;
    try
      AddValue(nil, 'document', '$', J);
      Root := FTree.Items.GetFirstNode;
      if Root <> nil then Root.Expand(False);
    finally
      J.Free;
    end;
  finally
    FTree.Items.EndUpdate;
  end;
end;

procedure TFbDocumentPage.Save;
var
  J: TJSONData;
  O: TJSONObject;
  NewId: string;
begin
  try
    J := GetJSON(FEdit.Text, True);
  except
    on E: Exception do
    begin
      MessageDlg('Save', 'The text is not valid JSON: ' + E.Message, mtError, [mbOK], 0);
      Exit;
    end;
  end;
  try
    if not (J is TJSONObject) then
    begin
      MessageDlg('Save', 'A document is a JSON object: { ... }.', mtError, [mbOK], 0);
      Exit;
    end;
    O := TJSONObject(J);
    NewId := '';
    if (O.Find('_id') <> nil) and (O.Find('_id').JSONType = jtString) then
      NewId := O.Strings['_id'];
    if (FId <> '') and (NewId <> '') and (NewId <> FId) then
    begin
      if MessageDlg('Save', Format('The _id was changed to "%s". Save the text as a new ' +
        'document under that id (this one stays as it is)?', [NewId]), mtConfirmation,
        [mbYes, mbNo], 0) <> mrYes then Exit;
      if O.Find('_rev') <> nil then O.Delete('_rev');
      if O.Find('_attachments') <> nil then O.Delete('_attachments');
      Ask('PUT', FbDocPath(FDb, NewId), @GotSaved, O.AsJSON, 1);
      Exit;
    end;
    if NewId = '' then
    begin
      if O.Find('_id') <> nil then O.Delete('_id');
      Ask('POST', FbDbPath(FDb), @GotSaved, O.AsJSON);
    end
    else
      Ask('PUT', FbDocPath(FDb, NewId), @GotSaved, O.AsJSON);
  finally
    J.Free;
  end;
end;

procedure TFbDocumentPage.GotSaved(R: TFbRequest);
var
  NewId: string;
begin
  if (R.Status = 409) and (FId <> '') and (R.Tag = 0) then
  begin
    if MessageDlg('Save', 'The document was changed on the server since it was read. ' +
      'Write your text over that change?', mtWarning, [mbYes, mbNo], 0) = mrYes then
      Ask('GET', FbDocPath(FDb, FId), @GotOverwriteRev)
    else
      FHost.Say('Not saved: Refresh to see the server''s revision');
    Exit;
  end;
  if not R.Ok then
  begin
    MessageDlg('Save', 'The server did not save it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  NewId := '';
  if R.JsonObject <> nil then NewId := R.JsonObject.Get('id', '');
  if R.Tag = 1 then
  begin
    { saved as another document: that one opens, this one stays as it was }
    FHost.Say(Format('Saved as "%s"', [NewId]));
    FHost.DocumentsChanged(FDb);
    FHost.OpenDocument(FDb, NewId);
    Exit;
  end;
  if FId = '' then
  begin
    FId := NewId;
    SetKey('doc:' + FDb + #0 + FId);
    FDeleteBtn.Enabled := True;
    FCloneBtn.Enabled := True;
  end;
  FHost.Say(Format('Saved "%s"', [FId]));
  FLoaded := FEdit.Text;
  SetDirty(False);
  FHost.DocumentsChanged(FDb);
  Reload;
end;

procedure TFbDocumentPage.GotOverwriteRev(R: TFbRequest);
var
  J: TJSONData;
begin
  if not R.Ok or (R.JsonObject = nil) or (R.JsonObject.Find('_rev') = nil) then
  begin
    FHost.Say('Could not read the server''s revision: ' + R.Error);
    Exit;
  end;
  try
    J := GetJSON(FEdit.Text, True);
  except
    Exit;
  end;
  try
    if J is TJSONObject then
    begin
      TJSONObject(J).Strings['_rev'] := R.JsonObject.Strings['_rev'];
      Ask('PUT', FbDocPath(FDb, FId), @GotSaved, J.AsJSON, 2);
    end;
  finally
    J.Free;
  end;
end;

procedure TFbDocumentPage.SaveClick(Sender: TObject);
begin
  Save;
end;

procedure TFbDocumentPage.RevertClick(Sender: TObject);
begin
  if FId = '' then Exit;
  FLoaded := FEdit.Text;
  SetDirty(False);
  Reload;
end;

procedure TFbDocumentPage.ReloadClick(Sender: TObject);
begin
  Reload;
end;

procedure TFbDocumentPage.CopyClick(Sender: TObject);
begin
  Clipboard.AsText := FEdit.Text;
  FHost.Say('Copied the document');
end;

procedure TFbDocumentPage.CloneClick(Sender: TObject);
var
  NewId: string;
  R: TFbRequest;
begin
  NewId := FId + '-copy';
  if not InputQuery('Clone', 'The new document''s id (its attachments are copied too):',
    NewId) then Exit;
  NewId := Trim(NewId);
  if (NewId = '') or (NewId = FId) then Exit;
  R := TFbRequest.Create;
  R.Method := 'COPY';
  R.Path := FbDocPath(FDb, FId);
  R.Owner := Self;
  R.OnDone := @GotCopied;
  SetLength(R.Headers, 1);
  R.Headers[0] := 'Destination: ' + NewId;
  FHost.Client.Send(R);
end;

procedure TFbDocumentPage.GotCopied(R: TFbRequest);
var
  NewId: string;
begin
  if not R.Ok then
  begin
    MessageDlg('Clone', 'The server did not copy it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  NewId := '';
  if R.JsonObject <> nil then NewId := R.JsonObject.Get('id', '');
  FHost.DocumentsChanged(FDb);
  if NewId <> '' then FHost.OpenDocument(FDb, NewId);
end;

procedure TFbDocumentPage.DeleteClick(Sender: TObject);
begin
  DeleteDocument;
end;

procedure TFbDocumentPage.DeleteDocument;
begin
  if (FId = '') or (FRev = '') then Exit;
  if MessageDlg('Delete', Format('Delete "%s" from "%s"? Its attachments go with it.',
    [FId, FDb]), mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  Ask('DELETE', FbDocPath(FDb, FId) + '?rev=' + FbEncode(FRev), @GotDeleted);
end;

procedure TFbDocumentPage.GotDeleted(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Delete', 'The server did not delete it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say(Format('Deleted "%s"', [FId]));
  FHost.DocumentsChanged(FDb);
  FLoaded := FEdit.Text;
  FHost.ClosePage(Self);
end;

procedure TFbDocumentPage.GotUuid(R: TFbRequest);
var
  Ids: TJSONData;
  J: TJSONObject;
begin
  if not R.Ok or (R.JsonObject = nil) or (FId <> '') or Dirty then Exit;
  Ids := R.JsonObject.Find('uuids');
  if not (Ids is TJSONArray) or (TJSONArray(Ids).Count = 0) then Exit;
  J := TJSONObject.Create(['_id', TJSONArray(Ids)[0].AsString]);
  try
    ShowText(J.FormatJSON([], 2));
  finally
    J.Free;
  end;
end;

{ ---------------------------------------------------------------- revisions -- }

procedure TFbDocumentPage.RevShowClick(Sender: TObject);
begin
  if FRevList.Selected = nil then Exit;
  if FRevList.Selected.SubItems[0] <> 'yes' then
  begin
    FRevText.Text := 'The server no longer keeps the body of this revision (compaction ' +
      'keeps only the latest ones).';
    Exit;
  end;
  Ask('GET', FbDocPath(FDb, FId) + '?rev=' + FbEncode(FRevList.Selected.Caption),
    @GotRevision);
end;

procedure TFbDocumentPage.GotRevision(R: TFbRequest);
begin
  if not R.Ok or (R.JsonObject = nil) then
  begin
    FRevText.Text := 'Could not read the revision: ' + R.Error;
    Exit;
  end;
  FRevText.Text := R.JsonObject.FormatJSON([], 2);
end;

procedure TFbDocumentPage.RevCompareClick(Sender: TObject);
var
  A, B, Out: TStringList;
  D: TFbDiff;
  i: Integer;
begin
  if Copy(Trim(FRevText.Text), 1, 1) <> '{' then
  begin
    FHost.Say('Show a revision first, then compare it');
    Exit;
  end;
  A := TStringList.Create;
  B := TStringList.Create;
  Out := TStringList.Create;
  try
    A.Text := FRevText.Text;
    B.Text := FEdit.Text;
    D := FbDiffLines(A, B);
    Out.Add('// - the revision shown   + the editor');
    for i := 0 to High(D) do Out.Add(D[i].Kind + ' ' + D[i].Text);
    FRevText.Text := Out.Text;
  finally
    A.Free;
    B.Free;
    Out.Free;
  end;
end;

procedure TFbDocumentPage.RevRestoreClick(Sender: TObject);
var
  J: TJSONData;
begin
  try
    J := GetJSON(FRevText.Text, True);
  except
    FHost.Say('Show a revision first (not a comparison), then restore it');
    Exit;
  end;
  try
    if not (J is TJSONObject) then Exit;
    { the old body on the current revision: Save makes it the newest }
    TJSONObject(J).Strings['_rev'] := FRev;
    FEdit.Text := TJSONObject(J).FormatJSON([], 2);
    FInner.ActivePage := FJsonTab;
    FHost.Say('The revision is in the editor: Save to make it the current one');
  finally
    J.Free;
  end;
end;

{ ---------------------------------------------------------------- conflicts -- }

procedure TFbDocumentPage.ConfSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
begin
  if not Selected or (Item = nil) then Exit;
  Ask('GET', FbDocPath(FDb, FId) + '?rev=' + FbEncode(Item.Caption), @GotConflictRev);
end;

procedure TFbDocumentPage.GotConflictRev(R: TFbRequest);
begin
  if not R.Ok or (R.JsonObject = nil) then
  begin
    FConfText.Text := 'Could not read the revision: ' + R.Error;
    FConfShown := '';
    Exit;
  end;
  FConfShown := R.JsonObject.Get('_rev', '');
  FConfText.Text := R.JsonObject.FormatJSON([], 2);
end;

procedure TFbDocumentPage.ConfKeepClick(Sender: TObject);
begin
  if (FConfShown = '') or (Length(FConflicts) = 0) then
  begin
    FHost.Say('Select the revision to keep first');
    Exit;
  end;
  if MessageDlg('Conflicts', Format('Keep revision %s and delete the other %d?',
    [FConfShown, Length(FConflicts)]), mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  KeepRevision(FConfShown);
end;

procedure TFbDocumentPage.KeepRevision(const ARev: string);
var
  Body: TJSONObject;
  Docs: TJSONArray;
  i: Integer;
begin
  Body := TJSONObject.Create;
  Docs := TJSONArray.Create;
  Body.Add('docs', Docs);
  try
    { Deleting the other leaves, rather than copying the kept body onto the winner's branch:
      a body copied there would lose its attachments, whose stubs belong to its own branch. }
    if ARev <> FRev then
      Docs.Add(TJSONObject.Create(['_id', FId, '_rev', FRev, '_deleted', True]));
    for i := 0 to High(FConflicts) do
      if FConflicts[i] <> ARev then
        Docs.Add(TJSONObject.Create(['_id', FId, '_rev', FConflicts[i], '_deleted', True]));
    Ask('POST', FbDbPath(FDb) + '/_bulk_docs', @GotResolved, Body.AsJSON);
  finally
    Body.Free;
  end;
end;

procedure TFbDocumentPage.GotResolved(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Conflicts', 'The server did not take it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say('The conflict is resolved');
  FConfShown := '';
  FConfText.Text := '';
  FLoaded := FEdit.Text;
  SetDirty(False);
  Reload;
end;

{ -------------------------------------------------------------- attachments -- }

function TFbDocumentPage.SelectedAttachment: string;
begin
  if FAttList.Selected = nil then Result := '' else Result := FAttList.Selected.Caption;
end;

procedure TFbDocumentPage.AttUploadClick(Sender: TObject);
var
  D: TOpenDialog;
begin
  D := TOpenDialog.Create(Self);
  try
    D.Title := 'Files to attach';
    D.Options := D.Options + [ofAllowMultiSelect, ofFileMustExist];
    if D.Execute then UploadFiles(D.Files);
  finally
    D.Free;
  end;
end;

procedure TFbDocumentPage.UploadFiles(AFiles: TStrings);
var
  Idle: Boolean;
begin
  if FId = '' then
  begin
    FHost.Say('Save the new document first, then attach files to it');
    Exit;
  end;
  if Dirty then
  begin
    FHost.Say('Save or revert the edits first: an upload makes a new revision');
    Exit;
  end;
  Idle := FUploads.Count = 0;
  FUploads.AddStrings(AFiles);
  FInner.ActivePage := FAttTab;
  if Idle then UploadNext;
end;

procedure TFbDocumentPage.UploadNext;
var
  F: string;
  S: TFileStream;
  Data: RawByteString;
  R: TFbRequest;
begin
  while FUploads.Count > 0 do
  begin
    F := FUploads[0];
    try
      S := TFileStream.Create(F, fmOpenRead or fmShareDenyWrite);
      try
        SetLength(Data, S.Size);
        if S.Size > 0 then S.ReadBuffer(Data[1], S.Size);
      finally
        S.Free;
      end;
    except
      on E: Exception do
      begin
        FHost.Say('Could not read ' + F + ': ' + E.Message);
        FUploads.Delete(0);
        Continue;
      end;
    end;
    FHost.Say(Format('Uploading %s (%s)...', [ExtractFileName(F), FbFormatBytes(Length(Data))]));
    R := TFbRequest.Create;
    R.Method := 'PUT';
    R.Path := FbAttachmentPath(FDb, FId, ExtractFileName(F)) + '?rev=' + FbEncode(FRev);
    R.Body := Data;
    R.ContentType := FbGuessType(F);
    R.Owner := Self;
    R.OnDone := @GotUploaded;
    FHost.Client.Send(R);
    Exit;
  end;
end;

procedure TFbDocumentPage.GotUploaded(R: TFbRequest);
var
  F: string;
begin
  F := '';
  if FUploads.Count > 0 then
  begin
    F := ExtractFileName(FUploads[0]);
    FUploads.Delete(0);
  end;
  if not R.Ok then
  begin
    FUploads.Clear;
    MessageDlg('Upload', Format('The server did not take %s: %s.', [F, R.Error]), mtError,
      [mbOK], 0);
    Reload;
    Exit;
  end;
  { each upload is a new revision, which the next one needs }
  if R.JsonObject <> nil then FRev := R.JsonObject.Get('rev', FRev);
  if FUploads.Count > 0 then UploadNext
  else
  begin
    FHost.Say('Uploaded ' + F);
    FHost.DocumentsChanged(FDb);
    Reload;
  end;
end;

procedure TFbDocumentPage.AttDownloadClick(Sender: TObject);
var
  R: TFbRequest;
begin
  if SelectedAttachment = '' then
  begin
    FHost.Say('Select a file first');
    Exit;
  end;
  R := TFbRequest.Create;
  R.Method := 'GET';
  R.Path := FbAttachmentPath(FDb, FId, SelectedAttachment);
  R.Accept := '*/*';
  R.Owner := Self;
  R.OnDone := @GotDownload;
  FHost.Client.Send(R);
end;

procedure TFbDocumentPage.GotDownload(R: TFbRequest);
var
  D: TSaveDialog;
  S: TFileStream;
begin
  if not R.Ok then
  begin
    FHost.Say('Could not download it: ' + R.Error);
    Exit;
  end;
  D := TSaveDialog.Create(Self);
  try
    D.Title := 'Save the attachment as';
    D.FileName := ExtractFileName(StringReplace(SelectedAttachment, '/', PathDelim,
      [rfReplaceAll]));
    D.Options := D.Options + [ofOverwritePrompt];
    if not D.Execute then Exit;
    S := TFileStream.Create(D.FileName, fmCreate);
    try
      if R.Response <> '' then S.WriteBuffer(R.Response[1], Length(R.Response));
    finally
      S.Free;
    end;
    FHost.Say(Format('Saved %s (%s)', [D.FileName, FbFormatBytes(Length(R.Response))]));
  finally
    D.Free;
  end;
end;

procedure TFbDocumentPage.AttDeleteClick(Sender: TObject);
begin
  if SelectedAttachment = '' then Exit;
  if MessageDlg('Delete', Format('Delete the attachment "%s"?', [SelectedAttachment]),
    mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  Ask('DELETE', FbAttachmentPath(FDb, FId, SelectedAttachment) + '?rev=' + FbEncode(FRev),
    @GotAttDeleted);
end;

procedure TFbDocumentPage.GotAttDeleted(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Delete', 'The server did not delete it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FHost.Say('Deleted the attachment');
  Reload;
end;

procedure TFbDocumentPage.AttSelect(Sender: TObject; Item: TListItem; Selected: Boolean);
var
  i: Integer;
  R: TFbRequest;
begin
  if not Selected or (Item = nil) then Exit;
  FPreviewImage.Picture.Clear;
  FPreviewText.Clear;
  for i := 0 to High(FAtts) do
    if FAtts[i].Name = Item.Caption then
    begin
      { a preview of what can be shown, and not too large to fetch on a click }
      if FAtts[i].Length > 8 * 1024 * 1024 then Exit;
      if (Pos('image/', FAtts[i].ContentType) <> 1) and
        (Pos('text/', FAtts[i].ContentType) <> 1) and
        (Pos('json', FAtts[i].ContentType) = 0) then Exit;
      R := TFbRequest.Create;
      R.Method := 'GET';
      R.Path := FbAttachmentPath(FDb, FId, FAtts[i].Name);
      R.Accept := '*/*';
      R.Owner := Self;
      R.OnDone := @GotPreview;
      FHost.Client.Send(R);
      Exit;
    end;
end;

procedure TFbDocumentPage.GotPreview(R: TFbRequest);
var
  M: TMemoryStream;
begin
  if not R.Ok then Exit;
  if Pos('image/', R.ResponseType) = 1 then
  begin
    FPreviewText.Visible := False;
    FPreviewImage.Visible := True;
    M := TMemoryStream.Create;
    try
      if R.Response <> '' then M.WriteBuffer(R.Response[1], Length(R.Response));
      M.Position := 0;
      try
        FPreviewImage.Picture.LoadFromStream(M);
      except
        FPreviewImage.Picture.Clear;
      end;
    finally
      M.Free;
    end;
  end
  else
  begin
    FPreviewImage.Visible := False;
    FPreviewText.Visible := True;
    FPreviewText.Text := Copy(R.Response, 1, 1024 * 1024);
  end;
end;

end.
