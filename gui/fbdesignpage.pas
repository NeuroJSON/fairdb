{ FairBird - a design document's page: its views, and its validation function.

  The views are listed on the left; the one selected is edited on the right, its map
  function above and its reduce below (none, one of the built-in reduces, or a function of
  its own).  The validate_doc_update function has a tab of its own.  Save writes the design
  document back, everything else in it kept; Run opens the view in the Query page.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbdesignpage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Dialogs,
  fpjson, jsonparser, SynEdit, SynHighlighterJScript, fbpage, fbclient, fbapi, fbtheme, fbflat;

type
  TFbDesignPage = class(TFbPage)
  private
    FDb, FId: string;         // FId: '_design/name', '' until a new one is saved
    FDoc: TJSONObject;        // the design document as read, edited in place
    FViews: TListBox;
    FMap, FReduceText, FValidate: TSynEdit;
    FReduce: TComboBox;
    FJs: TSynJScriptSyn;
    FInner: TPageControl;
    FCurrent: string;         // the view in the editors
    procedure GotDoc(R: TFbRequest);
    procedure GotSaved(R: TFbRequest);
    procedure ViewClick(Sender: TObject);
    procedure ReduceChange(Sender: TObject);
    procedure AddClick(Sender: TObject);
    procedure RemoveClick(Sender: TObject);
    procedure SaveClick(Sender: TObject);
    procedure RunClick(Sender: TObject);
    procedure ReloadClick(Sender: TObject);
    procedure KeepEdits;
    procedure ShowView(const AName: string);
    function Views: TJSONObject;
    function MakeEditor(AParent: TWinControl): TSynEdit;
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb, AId: string);
    destructor Destroy; override;
    procedure Reload; override;
    procedure Shown; override;
    procedure Save;
    { Saves a new design document as AName without asking for it. }
    procedure SaveAs(const AName: string);
    { Adds a view (what Add view does, without asking). }
    procedure AddView(const AName, AMap, AReduce: string);
    procedure ApplyTheme;
    property Id: string read FId;
    property ViewList: TListBox read FViews;
  end;

implementation

const
  Builtins: array[0..4] of string = ('(none)', '_count', '_sum', '_stats',
    '_approx_count_distinct');
  MapStart = 'function (doc) {' + LineEnding + '  emit(doc._id, null);' + LineEnding + '}';

function TFbDesignPage.MakeEditor(AParent: TWinControl): TSynEdit;
begin
  Result := TSynEdit.Create(Self);
  Result.Parent := AParent;
  Result.Align := alClient;
  Result.Highlighter := FJs;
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

constructor TFbDesignPage.CreateFor(AOwner: TPageControl; AHost: IFbHost;
  const ADb, AId: string);
var
  Tab: TTabSheet;
  Side, ReduceBox: TPanel;
  Split: TFbSplitter;
  L: TLabel;
  i: Integer;
  Bar: TPanel;
  B: TFbButton;
begin
  if AId = '' then inherited CreatePage(AOwner, AHost, 'design-new:' + ADb, 'New design document')
  else inherited CreatePage(AOwner, AHost, 'design:' + ADb + #0 + AId, AId);
  FDb := ADb;
  FId := AId;
  FDoc := TJSONObject.Create(['language', 'javascript', 'views', TJSONObject.Create]);
  FJs := TSynJScriptSyn.Create(Self);
  AddButton('Save', 'Save the design document (its views are rebuilt as needed)', @SaveClick);
  AddButton('Run view', 'Open the selected view in the Query page', @RunClick);
  AddButton('Refresh', 'Read the design document again', @ReloadClick);

  FInner := TPageControl.Create(Self);
  FInner.Parent := Self;
  FInner.Align := alClient;

  Tab := FInner.AddTabSheet;
  Tab.Caption := 'Views';
  Side := TPanel.Create(Self);
  Side.Parent := Tab;
  Side.Align := alLeft;
  Side.Width := 200;
  Side.BevelOuter := bvNone;
  Bar := TPanel.Create(Self);
  Bar.Parent := Side;
  Bar.Align := alBottom;
  Bar.Height := 36;
  Bar.BevelOuter := bvNone;
  B := TFbButton.Create(Self);
  B.Parent := Bar;
  B.Caption := 'Add view...';
  B.SetBounds(4, 4, 94, 28);
  B.OnClick := @AddClick;
  B := TFbButton.Create(Self);
  B.Parent := Bar;
  B.Caption := 'Remove';
  B.SetBounds(102, 4, 94, 28);
  B.OnClick := @RemoveClick;
  FViews := TListBox.Create(Self);
  FViews.Parent := Side;
  FViews.Align := alClient;
  FViews.OnClick := @ViewClick;
  Split := TFbSplitter.Create(Self);
  Split.Parent := Tab;
  Split.Align := alLeft;
  Split.Left := 210;

  ReduceBox := TPanel.Create(Self);
  ReduceBox.Parent := Tab;
  ReduceBox.Align := alBottom;
  ReduceBox.Height := 170;
  ReduceBox.BevelOuter := bvNone;
  Bar := TPanel.Create(Self);
  Bar.Parent := ReduceBox;
  Bar.Align := alTop;
  Bar.Height := 34;
  Bar.BevelOuter := bvNone;
  L := TLabel.Create(Self);
  L.Parent := Bar;
  L.Caption := 'Reduce';
  L.SetBounds(6, 9, 60, 20);
  FReduce := TComboBox.Create(Self);
  FReduce.Parent := Bar;
  FReduce.Style := csDropDownList;
  FReduce.SetBounds(70, 4, 230, 28);
  for i := 0 to High(Builtins) do FReduce.Items.Add(Builtins[i]);
  FReduce.Items.Add('a function of its own');
  FReduce.ItemIndex := 0;
  FReduce.OnChange := @ReduceChange;
  FReduceText := MakeEditor(ReduceBox);
  FReduceText.Visible := False;
  Split := TFbSplitter.Create(Self);
  Split.Parent := Tab;
  Split.Align := alBottom;
  Split.Top := 100;
  L := TLabel.Create(Self);
  L.Parent := Tab;
  L.Align := alTop;
  L.Caption := ' Map: emit(key, value) for each row the document makes';
  FMap := MakeEditor(Tab);

  Tab := FInner.AddTabSheet;
  Tab.Caption := 'Validation';
  L := TLabel.Create(Self);
  L.Parent := Tab;
  L.Align := alTop;
  L.Caption := ' validate_doc_update(newDoc, oldDoc, userCtx, secObj): throw({forbidden: "why"}) ' +
    'to refuse a write; empty for none';
  FValidate := MakeEditor(Tab);
  ApplyTheme;
  if FId = '' then AddView('all', MapStart, '');
end;

destructor TFbDesignPage.Destroy;
begin
  FDoc.Free;
  inherited Destroy;
end;

procedure TFbDesignPage.ApplyTheme;

  procedure Paint(E: TSynEdit);
  var
    i: Integer;
  begin
    if FbCurrentTheme = ftSystem then
    begin
      E.Color := clWindow;
      E.Font.Color := clWindowText;
      E.Gutter.Color := clBtnFace;
    end
    else
    begin
      E.Color := FbBlend(FbBase, FbText, 4);
      E.Font.Color := FbText;
      E.Gutter.Color := FbBase;
    end;
    E.LineHighlightColor.Background := clNone;
    for i := 0 to E.Gutter.Parts.Count - 1 do
    begin
      E.Gutter.Parts[i].MarkupInfo.Background := E.Gutter.Color;
      E.Gutter.Parts[i].MarkupInfo.Foreground := FbBlend(E.Gutter.Color, E.Font.Color, 55);
    end;
  end;

begin
  Paint(FMap);
  Paint(FReduceText);
  Paint(FValidate);
  if FbCurrentTheme = ftSystem then
  begin
    FJs.KeyAttri.Foreground := clNavy;
    FJs.StringAttri.Foreground := clMaroon;
    FJs.CommentAttri.Foreground := clGreen;
    FJs.NumberAttri.Foreground := clTeal;
  end
  else
  begin
    FJs.KeyAttri.Foreground := FbAccent;
    FJs.StringAttri.Foreground := FbBlend(FbText, TColor($003C78DC), 55);
    FJs.CommentAttri.Foreground := FbBlend(FbBase, FbText, 55);
    FJs.NumberAttri.Foreground := FbBlend(FbText, TColor($00A0A000), 50);
  end;
  FJs.KeyAttri.Style := [fsBold];
end;

function TFbDesignPage.Views: TJSONObject;
begin
  if not (FDoc.Find('views') is TJSONObject) then FDoc.Objects['views'] := TJSONObject.Create;
  Result := FDoc.Objects['views'];
end;

procedure TFbDesignPage.Reload;
begin
  if FId = '' then Exit;
  Ask('GET', FbDocPath(FDb, FId), @GotDoc);
end;

procedure TFbDesignPage.GotDoc(R: TFbRequest);
var
  i: Integer;
begin
  if not R.Ok or (R.JsonObject = nil) then
  begin
    FHost.Say('Could not read the design document: ' + R.Error);
    Exit;
  end;
  FDoc.Free;
  FDoc := R.JsonObject.Clone as TJSONObject;
  FCurrent := '';
  FViews.Items.Clear;
  for i := 0 to Views.Count - 1 do FViews.Items.Add(Views.Names[i]);
  if FDoc.Find('validate_doc_update') <> nil then
    FValidate.Text := FbCellText(FDoc.Find('validate_doc_update'))
  else
    FValidate.Text := '';
  if FViews.Items.Count > 0 then
  begin
    FViews.ItemIndex := 0;
    ShowView(FViews.Items[0]);
  end
  else
  begin
    FMap.Text := '';
    FReduceText.Text := '';
  end;
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbDesignPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Database'] := FDb;
    F.Values['Views'] := IntToStr(Views.Count);
    F.Values['Revision'] := FDoc.Get('_rev', '');
    if FId = '' then FHost.Inspect('New design document', F) else FHost.Inspect(FId, F);
  finally
    F.Free;
  end;
end;

procedure TFbDesignPage.KeepEdits;
var
  V: TJSONObject;
begin
  if (FCurrent = '') or not (Views.Find(FCurrent) is TJSONObject) then Exit;
  V := Views.Objects[FCurrent];
  V.Strings['map'] := FMap.Text;
  if FReduce.ItemIndex = 0 then
  begin
    if V.Find('reduce') <> nil then V.Delete('reduce');
  end
  else if FReduce.ItemIndex <= High(Builtins) then V.Strings['reduce'] := Builtins[FReduce.ItemIndex]
  else V.Strings['reduce'] := FReduceText.Text;
end;

procedure TFbDesignPage.ShowView(const AName: string);
var
  V: TJSONObject;
  Red: string;
  i: Integer;
begin
  KeepEdits;
  FCurrent := AName;
  if not (Views.Find(AName) is TJSONObject) then Exit;
  V := Views.Objects[AName];
  FMap.Text := FbCellText(V.Find('map'));
  Red := FbCellText(V.Find('reduce'));
  FReduce.ItemIndex := 0;
  FReduceText.Text := '';
  if Red <> '' then
  begin
    FReduce.ItemIndex := FReduce.Items.Count - 1;
    for i := 1 to High(Builtins) do
      if Red = Builtins[i] then FReduce.ItemIndex := i;
    if FReduce.ItemIndex = FReduce.Items.Count - 1 then FReduceText.Text := Red;
  end;
  ReduceChange(nil);
end;

procedure TFbDesignPage.ViewClick(Sender: TObject);
begin
  if FViews.ItemIndex >= 0 then ShowView(FViews.Items[FViews.ItemIndex]);
end;

procedure TFbDesignPage.ReduceChange(Sender: TObject);
begin
  FReduceText.Visible := FReduce.ItemIndex = FReduce.Items.Count - 1;
  if FReduceText.Visible and (Trim(FReduceText.Text) = '') then
    FReduceText.Text := 'function (keys, values, rereduce) {' + LineEnding +
      '  return values.length;' + LineEnding + '}';
end;

procedure TFbDesignPage.AddView(const AName, AMap, AReduce: string);
var
  V: TJSONObject;
begin
  KeepEdits;
  V := TJSONObject.Create(['map', AMap]);
  if AReduce <> '' then V.Strings['reduce'] := AReduce;
  if Views.Find(AName) <> nil then Views.Delete(AName);
  Views.Add(AName, V);
  if FViews.Items.IndexOf(AName) < 0 then FViews.Items.Add(AName);
  FViews.ItemIndex := FViews.Items.IndexOf(AName);
  FCurrent := '';
  ShowView(AName);
end;

procedure TFbDesignPage.AddClick(Sender: TObject);
var
  VName: string;
begin
  VName := '';
  if not InputQuery('Add view', 'The view''s name:', VName) then Exit;
  VName := Trim(VName);
  if VName = '' then Exit;
  AddView(VName, MapStart, '');
end;

procedure TFbDesignPage.RemoveClick(Sender: TObject);
var
  VName: string;
begin
  if FViews.ItemIndex < 0 then Exit;
  VName := FViews.Items[FViews.ItemIndex];
  if MessageDlg('Remove view', Format('Remove the view "%s" (when saved)?', [VName]),
    mtConfirmation, [mbYes, mbNo], 0) <> mrYes then Exit;
  FCurrent := '';
  if Views.Find(VName) <> nil then Views.Delete(VName);
  FViews.Items.Delete(FViews.ItemIndex);
  if FViews.Items.Count > 0 then
  begin
    FViews.ItemIndex := 0;
    ShowView(FViews.Items[0]);
  end;
end;

procedure TFbDesignPage.Save;
var
  VName: string;
begin
  KeepEdits;
  if Trim(FValidate.Text) <> '' then FDoc.Strings['validate_doc_update'] := FValidate.Text
  else if FDoc.Find('validate_doc_update') <> nil then FDoc.Delete('validate_doc_update');
  if FId = '' then
  begin
    VName := '';
    if not InputQuery('Save design document', 'Its name (it is saved as _design/name):',
      VName) then Exit;
    VName := Trim(VName);
    if VName = '' then Exit;
    if Copy(VName, 1, 8) <> '_design/' then VName := '_design/' + VName;
    FDoc.Strings['_id'] := VName;
    Ask('PUT', FbDocPath(FDb, VName), @GotSaved, FDoc.AsJSON);
  end
  else
    Ask('PUT', FbDocPath(FDb, FId), @GotSaved, FDoc.AsJSON);
end;

procedure TFbDesignPage.SaveAs(const AName: string);
var
  VName: string;
begin
  KeepEdits;
  VName := AName;
  if Copy(VName, 1, 8) <> '_design/' then VName := '_design/' + VName;
  FDoc.Strings['_id'] := VName;
  Ask('PUT', FbDocPath(FDb, VName), @GotSaved, FDoc.AsJSON);
end;

procedure TFbDesignPage.GotSaved(R: TFbRequest);
begin
  if not R.Ok then
  begin
    MessageDlg('Save', 'The server did not save it: ' + R.Error + '.', mtError, [mbOK], 0);
    Exit;
  end;
  if FId = '' then
  begin
    FId := FDoc.Get('_id', '');
    SetKey('design:' + FDb + #0 + FId);
    Caption := FId;
  end;
  FHost.Say('Saved ' + FId);
  FHost.DocumentsChanged(FDb);
  Reload;
end;

procedure TFbDesignPage.SaveClick(Sender: TObject);
begin
  Save;
end;

procedure TFbDesignPage.RunClick(Sender: TObject);
begin
  if (FId = '') or (FViews.ItemIndex < 0) then
  begin
    FHost.Say('Save the design document first, then run its views');
    Exit;
  end;
  FHost.OpenQuery(FDb, FId, FViews.Items[FViews.ItemIndex]);
end;

procedure TFbDesignPage.ReloadClick(Sender: TObject);
begin
  Reload;
end;

end.
