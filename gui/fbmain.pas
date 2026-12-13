{ FairBird - the main window.

  Laid out the way Fauxton is, as a native database manager: a navigator on the left (servers,
  their databases, and the parts of each), a tab per thing opened in the middle, an inspector
  on the right with facts about the selection, and along the bottom the activity pane, which
  lists every request the window makes so that what the GUI does can be repeated with curl.

  The window is built in code rather than from a form file: the pages are made as they are
  opened, and one place that says where everything goes is easier to keep true than a
  designer file and the code that fills it.  Sizes here are 96-dpi numbers; the form scaler
  (fbdpi) brings them to the screen's.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbmain;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Forms, Controls, Graphics, Dialogs, Menus, ComCtrls, ExtCtrls,
  StdCtrls, Buttons, ImgList, LCLIntf;

type
  { What a navigator node stands for.  Kept on the node (TTreeNode.Data) so a click can say
    what was clicked without parsing captions. }
  TFbNodeKind = (nkNone, nkServer, nkDatabase, nkDocuments, nkFolder, nkDocument,
    nkDesignDocs, nkDesignDoc, nkIndexes, nkChanges, nkAccess, nkUsage, nkReplication,
    nkTasks, nkUsers, nkConfig);

  TFbMain = class(TForm)
  private
    FMenu: TMainMenu;
    FTools: TToolBar;
    FToolIcons: TImageList;
    FTreeIcons: TImageList;
    FNavPanel: TPanel;
    FFilter: TEdit;
    FTree: TTreeView;
    FNavSplit: TSplitter;
    FInspector: TListView;
    FInspectSplit: TSplitter;
    FPages: TPageControl;
    FWelcome: TTabSheet;
    FActivity: TListView;
    FActivitySplit: TSplitter;
    FStatus: TStatusBar;
    FThemeItems: array of TMenuItem;
    procedure BuildMenu;
    procedure BuildToolBar;
    procedure BuildPanes;
    procedure BuildWelcome;
    function AddTool(const AIcon, AHint: string; AClick: TNotifyEvent): TToolButton;
    procedure AddSeparator;
    procedure ApplyTheme;
    procedure ApplyNativeChrome;
    procedure ThemeClick(Sender: TObject);
    procedure AboutClick(Sender: TObject);
    procedure HelpClick(Sender: TObject);
    procedure QuitClick(Sender: TObject);
    procedure ConnectClick(Sender: TObject);
    procedure NotYet(Sender: TObject);
    procedure WindowShown(Sender: TObject);
  public
    constructor Create(AOwner: TComponent); override;
    { Builds the icon lists at the size the display wants.  Called once the forms have been
      scaled (fairbird.lpr), because before that the size is not known. }
    procedure BuildIcons;
    { Adds one line to the activity pane: what was asked, how it ended, how long it took. }
    procedure LogRequest(const AMethod, APath: string; AStatus: Integer; AMillis: Int64);
    { The window's own check (--self-test): every pane is there, every icon resolves, every
      theme applies.  Returns the number of failures, each one also written to stdout. }
    function RunSelfTest: Integer;
  end;

var
  fmMain: TFbMain;

implementation

uses
  fbicons, fbtheme, fbdpi, fbabout;

type
  TColourAccess = class(TControl);

const
  { Icons the toolbar and the navigator use; the image lists hold them in this order. }
  ToolIconNames: array[0..12] of string = (
    'host', 'reload', 'database', 'newfile', 'save', 'delete', 'find', 'share',
    'run', 'stop', 'prefs', 'help', 'about');
  TreeIconNames: array[0..15] of string = (
    'host', 'database', 'folder', 'doc', 'docmodified', 'codeform', 'bookmark', 'watch',
    'accept', 'figures', 'share', 'profiler', 'workspace', 'prefs', 'collapsed', 'expanded');

function ToolIcon(const AName: string): Integer;
var
  i: Integer;
begin
  for i := 0 to High(ToolIconNames) do
    if ToolIconNames[i] = AName then Exit(i);
  Result := -1;
end;

constructor TFbMain.Create(AOwner: TComponent);
begin
  { No form file: the window is built here. }
  inherited CreateNew(AOwner);
  Caption := 'FairBird';
  Position := poScreenCenter;
  Width := 1180;
  Height := 760;
  OnShow := @WindowShown;
  FbLoadTheme;
  BuildMenu;
  BuildToolBar;
  BuildPanes;
  BuildWelcome;
  ApplyTheme;
end;

procedure TFbMain.BuildMenu;

  function Item(AParent: TMenuItem; const ACaption: string; AClick: TNotifyEvent;
    AShortCut: TShortCut = 0): TMenuItem;
  begin
    Result := TMenuItem.Create(FMenu);
    Result.Caption := ACaption;
    Result.OnClick := AClick;
    Result.ShortCut := AShortCut;
    AParent.Add(Result);
  end;

var
  Head, Sub: TMenuItem;
  T: TFbTheme;
begin
  FMenu := TMainMenu.Create(Self);
  Menu := FMenu;

  Head := Item(FMenu.Items, '&File', nil);
  Item(Head, '&Connect to a server...', @ConnectClick, ShortCut(Ord('L'), [ssCtrl]));
  Item(Head, '-', nil);
  Item(Head, '&Quit', @QuitClick, ShortCut(Ord('Q'), [ssCtrl]));

  Head := Item(FMenu.Items, '&View', nil);
  Item(Head, '&Refresh', @NotYet, ShortCut($74 { F5 }, []));
  Sub := Item(Head, '&Theme', nil);
  SetLength(FThemeItems, Ord(High(TFbTheme)) + 1);
  for T := Low(TFbTheme) to High(TFbTheme) do
  begin
    FThemeItems[Ord(T)] := Item(Sub, FbThemeNames[T], @ThemeClick);
    FThemeItems[Ord(T)].Tag := Ord(T);
    FThemeItems[Ord(T)].RadioItem := True;
    FThemeItems[Ord(T)].GroupIndex := 1;
  end;

  Head := Item(FMenu.Items, '&Help', nil);
  Item(Head, 'FairDB &documentation', @HelpClick, ShortCut($70 { F1 }, []));
  Item(Head, '&About FairBird', @AboutClick);
end;

function TFbMain.AddTool(const AIcon, AHint: string; AClick: TNotifyEvent): TToolButton;
begin
  Result := TToolButton.Create(FTools);
  Result.Parent := FTools;
  Result.ImageIndex := ToolIcon(AIcon);
  Result.Hint := AHint;
  Result.ShowHint := True;
  Result.OnClick := AClick;
  { Placed after the last one: a tool button goes where its Left says, and a new one at 0
    would land in front of the others. }
  Result.Left := FTools.ButtonCount * 1000;
end;

procedure TFbMain.AddSeparator;
var
  B: TToolButton;
begin
  B := TToolButton.Create(FTools);
  B.Parent := FTools;
  B.Style := tbsSeparator;
  B.Left := FTools.ButtonCount * 1000;
end;

procedure TFbMain.BuildToolBar;
begin
  FToolIcons := TImageList.Create(Self);
  FTools := TToolBar.Create(Self);
  FTools.Parent := Self;
  FTools.Align := alTop;
  FTools.Images := FToolIcons;
  FTools.ShowCaptions := False;
  FTools.Flat := True;
  FTools.EdgeBorders := [];
  FTools.AutoSize := True;

  AddTool('host', 'Connect to a server (Ctrl+L)', @ConnectClick);
  AddTool('reload', 'Refresh (F5)', @NotYet);
  AddSeparator;
  AddTool('database', 'New database', @NotYet);
  AddTool('newfile', 'New document', @NotYet);
  AddTool('save', 'Save the document', @NotYet);
  AddTool('delete', 'Delete the selection', @NotYet);
  AddSeparator;
  AddTool('find', 'Query: Mango, a view, search or aggregation', @NotYet);
  AddTool('share', 'Replicate', @NotYet);
  AddSeparator;
  AddTool('run', 'Start the local server', @NotYet);
  AddTool('stop', 'Stop the local server', @NotYet);
  AddSeparator;
  AddTool('help', 'FairDB documentation (F1)', @HelpClick);
end;

procedure TFbMain.BuildPanes;
var
  Col: TListColumn;
  Root: TTreeNode;
begin
  FStatus := TStatusBar.Create(Self);
  FStatus.Parent := Self;
  FStatus.SimplePanel := False;
  with FStatus.Panels.Add do
  begin
    Text := 'Not connected';
    Width := 360;
  end;
  with FStatus.Panels.Add do
    Width := 160;
  with FStatus.Panels.Add do
    Width := 200;

  { The activity pane, along the bottom under everything else. }
  FActivity := TListView.Create(Self);
  FActivity.Parent := Self;
  FActivity.Align := alBottom;
  FActivity.Height := 130;
  FActivity.ViewStyle := vsReport;
  FActivity.ReadOnly := True;
  FActivity.RowSelect := True;
  Col := FActivity.Columns.Add;
  Col.Caption := 'Method';
  Col.Width := 80;
  Col := FActivity.Columns.Add;
  Col.Caption := 'Request';
  Col.Width := 640;
  Col := FActivity.Columns.Add;
  Col.Caption := 'Status';
  Col.Width := 70;
  Col := FActivity.Columns.Add;
  Col.Caption := 'Time';
  Col.Width := 80;

  FActivitySplit := TSplitter.Create(Self);
  FActivitySplit.Parent := Self;
  FActivitySplit.Align := alBottom;
  { Controls aligned to the same edge stack by their Top, not by the order they were made:
    the status bar lowest, the activity pane over it, its splitter over that. }
  FStatus.Top := 30000;
  FActivity.Top := 20000;
  FActivitySplit.Top := 10000;

  { The navigator: a filter box over the tree. }
  FNavPanel := TPanel.Create(Self);
  FNavPanel.Parent := Self;
  FNavPanel.Align := alLeft;
  FNavPanel.Width := 280;
  FNavPanel.BevelOuter := bvNone;

  FFilter := TEdit.Create(Self);
  FFilter.Parent := FNavPanel;
  FFilter.Align := alTop;
  FFilter.TextHint := 'Filter databases and documents';
  FFilter.BorderSpacing.Around := 4;

  FTreeIcons := TImageList.Create(Self);
  FTree := TTreeView.Create(Self);
  FTree.Parent := FNavPanel;
  FTree.Align := alClient;
  FTree.Images := FTreeIcons;
  FTree.ReadOnly := True;
  FTree.RowSelect := True;
  FTree.ShowLines := False;
  FTree.BorderStyle := bsNone;
  Root := FTree.Items.Add(nil, 'No server: connect to one, or start a local server');
  Root.ImageIndex := 0;
  Root.SelectedIndex := 0;

  FNavSplit := TSplitter.Create(Self);
  FNavSplit.Parent := Self;
  FNavSplit.Align := alLeft;
  FNavSplit.Left := FNavPanel.Width + 1;

  { The inspector, on the right: name and value of what the selection is. }
  FInspector := TListView.Create(Self);
  FInspector.Parent := Self;
  FInspector.Align := alRight;
  FInspector.Width := 260;
  FInspector.ViewStyle := vsReport;
  FInspector.ReadOnly := True;
  FInspector.ShowColumnHeaders := False;
  Col := FInspector.Columns.Add;
  Col.Width := 110;
  Col := FInspector.Columns.Add;
  Col.Width := 140;

  FInspectSplit := TSplitter.Create(Self);
  FInspectSplit.Parent := Self;
  FInspectSplit.Align := alRight;
  FInspectSplit.Left := FInspector.Left - 1;

  FPages := TPageControl.Create(Self);
  FPages.Parent := Self;
  FPages.Align := alClient;
end;

procedure TFbMain.BuildWelcome;
const
  Inset = 40;
var
  Logo: TImage;
  Png: TPortableNetworkGraphic;
  Title, Body: TLabel;
  Connect, Local: TButton;
begin
  FWelcome := TTabSheet.Create(FPages);
  FWelcome.PageControl := FPages;
  FWelcome.Caption := 'Welcome';

  { Straight on the page, at an inset: a panel to hold them drew its own, lighter, face. }

  Logo := TImage.Create(FWelcome);
  Logo.Parent := FWelcome;
  Logo.SetBounds(Inset, Inset, 112, 112);
  Logo.Stretch := True;
  Logo.Proportional := True;
  Png := FbAppLogo;
  if Png <> nil then
    try
      Logo.Picture.Assign(Png);
    finally
      Png.Free;
    end;

  Title := TLabel.Create(FWelcome);
  Title.Parent := FWelcome;
  Title.Left := Inset + 136;
  Title.Top := Inset + 8;
  Title.Caption := 'FairBird';
  Title.Font.Style := [fsBold];
  Title.Font.Size := FbScalePointSize(18);

  Body := TLabel.Create(FWelcome);
  Body.Parent := FWelcome;
  Body.Left := Inset + 136;
  Body.Top := Inset + 52;
  { A fixed box rather than AutoSize: gtk2 sizes an auto-sized label to its longest line
    before it wraps, so the text ran off the right edge instead of wrapping. }
  Body.AutoSize := False;
  Body.WordWrap := True;
  Body.Width := 440;
  Body.Height := 90;
  Body.Caption :=
    'Browse and manage FairDB and CouchDB servers: databases, documents, attachments ' +
    'and N-D arrays; queries; access, users and replication.' + LineEnding + LineEnding +
    'Connect to a server by its address, or start a FairDB server on this computer.';

  Connect := TButton.Create(FWelcome);
  Connect.Parent := FWelcome;
  Connect.Caption := 'Connect to a server...';
  Connect.SetBounds(Inset + 136, Inset + 150, 190, 32);
  Connect.OnClick := @ConnectClick;

  Local := TButton.Create(FWelcome);
  Local.Parent := FWelcome;
  Local.Caption := 'Start a local server...';
  Local.SetBounds(Inset + 340, Inset + 150, 190, 32);
  Local.OnClick := @NotYet;
end;

procedure TFbMain.BuildIcons;
var
  Tool, Tree: Integer;
begin
  Tool := FbScale96(24);
  Tree := FbScale96(16);
  FToolIcons.Width := Tool;
  FToolIcons.Height := Tool;
  FbBuildIconList(FToolIcons, ToolIconNames, FbText);
  FTreeIcons.Width := Tree;
  FTreeIcons.Height := Tree;
  FbBuildIconList(FTreeIcons, TreeIconNames, FbText);
  FTools.ButtonWidth := Tool + FbScale96(10);
  FTools.ButtonHeight := Tool + FbScale96(10);
end;

procedure TFbMain.ApplyTheme;

  { A field carries its own background, so it gets both halves: the paper colour and the
    ink to go on it.  Giving it only the ink is how a window ends up with the theme's dark
    text on the desktop's dark field. }
  procedure Field(AControl: TControl);
  begin
    TColourAccess(AControl).ParentColor := False;
    TColourAccess(AControl).Color := FbBlend(FbBase, FbText, 4);
    TColourAccess(AControl).ParentFont := False;
    TColourAccess(AControl).Font.Color := FbText;
  end;

var
  T: TFbTheme;
begin
  { First the widget set's own resource style: a notebook's tab strip, the status bar's
    face and the field behind selected text are drawn from it whatever the control says. }
  if FbCurrentTheme = ftSystem then
    FbApplyChromeColours(clNone, clNone, clNone, clNone, clNone, clNone)
  else
    FbApplyChromeColours(FbBase, FbText, FbAccent, FbBlend(FbBase, FbText, 4),
      FbReadable(FbAccent), FbBlend(FbBase, FbAccent, 22));

  if FbCurrentTheme = ftSystem then
  begin
    Color := clDefault;
    Font.Color := clDefault;
    for T := Low(TFbTheme) to High(TFbTheme) do
      FThemeItems[Ord(T)].Checked := T = ftSystem;
    Exit;
  end;
  Color := FbBase;
  Font.Color := FbText;
  FNavPanel.Color := FbBase;
  Field(FTree);
  Field(FFilter);
  Field(FInspector);
  Field(FActivity);
  for T := Low(TFbTheme) to High(TFbTheme) do
    FThemeItems[Ord(T)].Checked := T = FbCurrentTheme;
end;

{ What the visual styles draw whatever Color says (Windows' scroll bars and title bar).
  Applied once the window has a handle, and again with each theme. }
procedure TFbMain.ApplyNativeChrome;
var
  Dark: Boolean;
  r, g, b: Byte;
  i: Integer;
begin
  RedGreenBlue(ColorToRGB(FbBase), r, g, b);
  Dark := (FbCurrentTheme <> ftSystem) and (r * 299 + g * 587 + b * 114 < 128000);
  FbNativeScrollBars(FTree, Dark);
  FbNativeScrollBars(FInspector, Dark);
  FbNativeScrollBars(FActivity, Dark);
  for i := 0 to Screen.FormCount - 1 do
    FbNativeTitleBar(Screen.Forms[i], Dark);
end;

procedure TFbMain.WindowShown(Sender: TObject);
begin
  ApplyNativeChrome;
end;

procedure TFbMain.ThemeClick(Sender: TObject);
begin
  FbSetTheme(TFbTheme((Sender as TMenuItem).Tag));
  FbSaveTheme;
  ApplyTheme;
  ApplyNativeChrome;
  BuildIcons;
  Invalidate;
end;

procedure TFbMain.AboutClick(Sender: TObject);
begin
  FbShowAbout(Self);
end;

procedure TFbMain.HelpClick(Sender: TObject);
begin
  OpenURL(FbHomePage + '#readme');
end;

procedure TFbMain.QuitClick(Sender: TObject);
begin
  Close;
end;

procedure TFbMain.ConnectClick(Sender: TObject);
begin
  NotYet(Sender);
end;

procedure TFbMain.NotYet(Sender: TObject);
begin
  FStatus.Panels[0].Text := 'Not available yet in this build';
end;

procedure TFbMain.LogRequest(const AMethod, APath: string; AStatus: Integer;
  AMillis: Int64);
var
  It: TListItem;
begin
  It := FActivity.Items.Add;
  It.Caption := AMethod;
  It.SubItems.Add(APath);
  if AStatus > 0 then It.SubItems.Add(IntToStr(AStatus))
  else It.SubItems.Add('failed');
  It.SubItems.Add(IntToStr(AMillis) + ' ms');
  It.MakeVisible(False);
end;

function TFbMain.RunSelfTest: Integer;
var
  Failures: Integer;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(Failures);
    WriteLn('FAIL: ', AWhat);
  end;

var
  Names: TStringArray;
  Png: TPortableNetworkGraphic;
  i: Integer;
  T, Was: TFbTheme;
begin
  Failures := 0;
  { Every icon the program names has artwork, except the drawn chevrons: a name in
    fbicons that packaging/icons.map lost would be a blank button. }
  Names := FbIconNames;
  for i := 0 to High(Names) do
  begin
    if (Names[i] = 'collapsed') or (Names[i] = 'expanded') then Continue;
    Png := FbIconPng(Names[i], 24);
    Check(Png <> nil, 'icon "' + Names[i] + '" has no artwork in fairbird.res');
    Png.Free;
  end;
  for i := 0 to High(ToolIconNames) do
    Check(FbIconIndex(ToolIconNames[i]) >= 0, 'tool icon "' + ToolIconNames[i] + '" unknown');
  for i := 0 to High(TreeIconNames) do
    Check(FbIconIndex(TreeIconNames[i]) >= 0, 'tree icon "' + TreeIconNames[i] + '" unknown');
  Png := FbAppLogo;
  Check(Png <> nil, 'no logo in fairbird.res');
  Png.Free;

  BuildIcons;
  Check(FToolIcons.Count = Length(ToolIconNames), 'toolbar image list incomplete');
  Check(FTreeIcons.Count = Length(TreeIconNames), 'tree image list incomplete');
  Check(FTools.ButtonCount > 10, 'toolbar has no buttons');
  Check(FTree.Items.Count = 1, 'navigator does not start with its one placeholder');
  Check(FPages.PageCount = 1, 'the welcome page is missing');
  Check(FActivity.Columns.Count = 4, 'activity pane columns');

  LogRequest('GET', '/_up', 200, 3);
  Check(FActivity.Items.Count = 1, 'activity pane does not log');

  { Every theme applies without an exception, and the one chosen before comes back. }
  Was := FbCurrentTheme;
  for T := Low(TFbTheme) to High(TFbTheme) do
  begin
    FbSetTheme(T);
    ApplyTheme;
    Check(FThemeItems[Ord(T)].Checked, 'theme "' + FbThemeNames[T] + '" not checked');
  end;
  FbSetTheme(Was);
  ApplyTheme;
  Result := Failures;
end;

end.
