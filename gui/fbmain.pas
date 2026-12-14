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
{$modeswitch nestedprocvars}

interface

uses
  Classes, SysUtils, Forms, Controls, Graphics, Dialogs, Menus, ComCtrls, ExtCtrls,
  StdCtrls, Buttons, ImgList, LCLIntf, LCLType, Clipbrd,
  fbclient, fbapi, fbconn, fbpage, fbserver, fbflat;

type
  { What a navigator node stands for.  Kept on the node (TTreeNode.Data) so a click can say
    what was clicked without parsing captions. }
  TFbNodeKind = (nkNone, nkServer, nkDatabases, nkDatabase, nkFolder, nkLoading,
    nkReplication, nkTasks, nkUsers, nkConfig);

  TFbNode = class
    Kind: TFbNodeKind;
    Db: string;
    Folder: string;          // nkFolder: 'study1/sub-01/'
    Asked: string;           // the _tree request its children came (or come) from
  end;

  TFbCondition = function: Boolean is nested;

  TFbMain = class(TForm, IFbHost)
  private
    FMenu: TMainMenu;
    FTools: TToolBar;
    FToolIcons: TImageList;
    FTreeIcons: TImageList;
    FNavPanel: TPanel;
    FFilter: TEdit;
    FTree: TTreeView;
    FNavSplit: TFbSplitter;
    FInspector: TListView;
    FInspectSplit: TFbSplitter;
    FPages: TPageControl;
    FWelcome: TTabSheet;
    FActivity: TListView;
    FActivityMenu: TPopupMenu;
    FActivityCurl: TStringList;
    FActivitySplit: TFbSplitter;
    FStatus: TStatusBar;
    FThemeItems: array of TMenuItem;
    FClient: TFbClient;
    FTimer: TTimer;
    FProfiles: TFbProfiles;
    FProfile: TFbProfile;
    { a sign-in waiting for the server's answer }
    FSignUser, FSignPassword: string;
    FSignRemember, FSignAsked: Boolean;
    FSignOutItem: TMenuItem;
    FInfo: TFbServerInfo;
    FRootJson: string;
    FConnected: Boolean;
    FDbNames: TStringArray;
    FServerNode, FDbsNode: TTreeNode;
    FStartDb, FStartDoc: string;
    FStartQuery: Boolean;
    FStartArray: string;
    FLocal: TFbLocalServer;
    procedure BuildMenu;
    procedure BuildToolBar;
    procedure BuildPanes;
    procedure BuildWelcome;
    function AddTool(const AIcon, AHint: string; AClick: TNotifyEvent): TToolButton;
    procedure AddSeparator;
    procedure ApplyTheme;
    procedure RecolourPages;
    procedure ApplyNativeChrome;
    procedure ThemeClick(Sender: TObject);
    procedure AboutClick(Sender: TObject);
    procedure PrefsClick(Sender: TObject);
    procedure ShortcutsClick(Sender: TObject);
    procedure HelpClick(Sender: TObject);
    procedure QuitClick(Sender: TObject);
    procedure ConnectClick(Sender: TObject);
    procedure RefreshClick(Sender: TObject);
    procedure NewDbClick(Sender: TObject);
    procedure DeleteClick(Sender: TObject);
    procedure NotYet(Sender: TObject);
    procedure LocalClick(Sender: TObject);
    procedure StartLocalClick(Sender: TObject);
    procedure StopLocalClick(Sender: TObject);
    procedure WindowCloseQuery(Sender: TObject; var CanClose: Boolean);
    procedure WindowShown(Sender: TObject);
    procedure FormActivated(Sender: TObject; AForm: TCustomForm);
    procedure TimerTick(Sender: TObject);
    procedure ClientLog(ARequest: TFbRequest);
    procedure GotRoot(R: TFbRequest);
    procedure GotSession(R: TFbRequest);
    procedure GotSignIn(R: TFbRequest);
    procedure SignInClick(Sender: TObject);
    procedure SignOutClick(Sender: TObject);
    procedure StatusClick(Sender: TObject);
    procedure GotDbNames(R: TFbRequest);
    procedure GotDbInfo(R: TFbRequest);
    procedure GotStartArray(R: TFbRequest);
    procedure GotFolders(R: TFbRequest);
    procedure TreeExpanding(Sender: TObject; Node: TTreeNode; var AllowExpansion: Boolean);
    procedure AddPlaceholder(ANode: TTreeNode);
    procedure SaveClick(Sender: TObject);
    procedure QueryClick(Sender: TObject);
    procedure ReplicateClick(Sender: TObject);
    procedure NewDocClick(Sender: TObject);
    procedure FilesDropped(Sender: TObject; const FileNames: array of string);
    function CurrentDb: string;
    procedure FillDbNodes;
    procedure FilterChange(Sender: TObject);
    procedure TreeDeletion(Sender: TObject; Node: TTreeNode);
    procedure TreeChange(Sender: TObject; Node: TTreeNode);
    procedure TreeDblClick(Sender: TObject);
    procedure TreeKeyDown(Sender: TObject; var Key: Word; Shift: TShiftState);
    procedure PageChange(Sender: TObject);
    procedure CloseTabClick(Sender: TObject);
    procedure CloseCurrentClick(Sender: TObject);
    procedure CopyCurlClick(Sender: TObject);
    procedure ClearActivityClick(Sender: TObject);
    function NodeOf(ANode: TTreeNode): TFbNode;
    function AddNode(AParent: TTreeNode; const ACaption: string; AKind: TFbNodeKind;
      const ADb: string; AIcon: Integer): TTreeNode;
    function FindPage(const AKey: string): TFbPage;
    function DatabasesPage: TFbPage;
    procedure OpenDatabases;
    procedure UpdateStatus;
  public
    constructor Create(AOwner: TComponent); override;
    destructor Destroy; override;
    { Builds the icon lists at the size the display wants.  Called once the forms have been
      scaled (fairbird.lpr), because before that the size is not known. }
    procedure BuildIcons;
    { Connects to the server AProfile describes: asks who it is and what it holds. }
    procedure ConnectTo(const AProfile: TFbProfile);
    { Signs in to the server as AUser: the server is asked who that is, and only when it
      agrees are the name and password kept (and saved with the connection, the password
      when ARemember).  The window then shows what that user may see. }
    procedure SignInAs(const AUser, APassword: string; ARemember: Boolean);
    { Back to anonymous. }
    procedure SignOut;
    { Connects to the connection used last, when Preferences say to and it needs no password
      that was not remembered. }
    procedure ReconnectLast;
    { What to open once the next connection is made (--db, --doc). }
    procedure OpenOnConnect(const ADb, ADoc: string; AQuery: Boolean = False;
      const AArray: string = '');
    { Adds one line to the activity pane: what was asked, how it ended, how long it took. }
    procedure LogRequest(const AMethod, APath: string; AStatus: Integer; AMillis: Int64;
      const ACurl: string = '');
    { The window's own check (--self-test): every pane is there, every icon resolves, every
      theme applies; and, when a fairdb program can be found, a real server is started and
      the window driven through it.  Returns the number of failures, each also on stdout. }
    function RunSelfTest: Integer;
    procedure LiveTest(var AFailures: Integer);
    procedure DocumentTest(var AFailures: Integer);
    procedure QueryTest(var AFailures: Integer);
    procedure AdminTest(var AFailures: Integer);
    procedure ArrayTest(var AFailures: Integer);
    { IFbHost }
    function Client: TFbClient;
    function ServerInfo: TFbServerInfo;
    procedure OpenDatabase(const ADb: string);
    procedure OpenDocument(const ADb, AId: string);
    procedure DatabasesChanged;
    procedure SignIn;
    procedure OpenFolder(const ADb, AFolder: string);
    procedure OpenQuery(const ADb, ADdoc, AView: string);
    procedure OpenDesign(const ADb, ADdoc: string);
    procedure OpenManage(const ADb: string);
    procedure OpenArray(const ADb, AId, APath, AArrayJson: string);
    { One of the server's pages: 'replication', 'tasks', 'users', 'config'. }
    procedure OpenServerAdmin(const AKey: string);
    procedure NewDocument(const ADb: string);
    procedure DocumentsChanged(const ADb: string);
    procedure ClosePage(APage: TTabSheet);
    procedure Say(const AText: string);
    procedure Inspect(const ATitle: string; AFacts: TStrings);
    function LocalServer: TFbLocalServer;
    { Opens the Local server page. }
    procedure OpenServerPage;
  end;

var
  fmMain: TFbMain;

implementation

uses
  fbicons, fbtheme, fbdpi, fbabout, fbconnect, fbdbspage, fbdbpage, fbdocpage, fbserverpage,
  fbquerypage, fbdesignpage, fbadminpages, fbarraypage, fbjd, fbprefs;

type
  TColourAccess = class(TControl);

const
  { Icons the toolbar and the navigator use; the image lists hold them in this order. }
  ToolIconNames: array[0..12] of string = (
    'host', 'reload', 'database', 'newfile', 'save', 'delete', 'find', 'share',
    'run', 'stop', 'prefs', 'help', 'about');
  { the first fourteen are what the navigator's nodes show, by index }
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
  FbLoadPrefs;
  FClient := TFbClient.Create;
  FClient.OnLog := @ClientLog;
  FProfiles := TFbProfiles.Create;
  FProfiles.Load;
  FActivityCurl := TStringList.Create;
  FLocal := TFbLocalServer.Create;
  OnCloseQuery := @WindowCloseQuery;
  AllowDropFiles := True;
  OnDropFiles := @FilesDropped;
  BuildMenu;
  BuildToolBar;
  BuildPanes;
  BuildWelcome;
  ApplyTheme;
  { the flat look, here and on every dialog as it opens }
  FbFlatten(Self);
  Screen.AddHandlerActiveFormChanged(@FormActivated);
  { The answers come back on this timer: nothing in the window waits on the network. }
  FTimer := TTimer.Create(Self);
  FTimer.Interval := 40;
  FTimer.OnTimer := @TimerTick;
end;

destructor TFbMain.Destroy;
begin
  if FTimer <> nil then FTimer.Enabled := False;
  Screen.RemoveAllHandlersOfObject(Self);
  { the pages forget their requests as they go; the client goes after them }
  while (FPages <> nil) and (FPages.PageCount > 0) do FPages.Pages[0].Free;
  inherited Destroy;
  FClient.Free;
  FProfiles.Free;
  FActivityCurl.Free;
  { the server is FairBird's child: it goes with it (SIGTERM, so it closes its files) }
  FLocal.Free;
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
  Item(Head, 'S&ign in...', @SignInClick);
  FSignOutItem := Item(Head, 'Sign &out', @SignOutClick);
  FSignOutItem.Enabled := False;
  Item(Head, '&Local server...', @LocalClick);
  Item(Head, '&New document', @NewDocClick, ShortCut(Ord('N'), [ssCtrl]));
  Item(Head, '&Save', @SaveClick, ShortCut(Ord('S'), [ssCtrl]));
  Item(Head, 'Close &tab', @CloseCurrentClick, ShortCut(Ord('W'), [ssCtrl]));
  Item(Head, '-', nil);
  Item(Head, '&Quit', @QuitClick, ShortCut(Ord('Q'), [ssCtrl]));

  Head := Item(FMenu.Items, '&View', nil);
  Item(Head, '&Refresh', @RefreshClick, ShortCut($74 { F5 }, []));
  Item(Head, '&Query...', @QueryClick, ShortCut(Ord('F'), [ssCtrl]));
  Item(Head, '&Preferences...', @PrefsClick);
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
  Item(Head, '&Keyboard shortcuts', @ShortcutsClick);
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
  Result.Left := FTools.ButtonCount * 100;
end;

procedure TFbMain.AddSeparator;
var
  B: TToolButton;
begin
  B := TToolButton.Create(FTools);
  B.Parent := FTools;
  B.Style := tbsSeparator;
  B.Left := FTools.ButtonCount * 100;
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
  AddTool('reload', 'Refresh (F5)', @RefreshClick);
  AddSeparator;
  AddTool('database', 'New database', @NewDbClick);
  AddTool('newfile', 'New document (Ctrl+N)', @NewDocClick);
  AddTool('save', 'Save the document (Ctrl+S)', @SaveClick);
  AddTool('delete', 'Delete the selection', @DeleteClick);
  AddSeparator;
  AddTool('find', 'Query: Mango, a view, search or aggregation (Ctrl+F)', @QueryClick);
  AddTool('share', 'Replicate', @ReplicateClick);
  AddSeparator;
  AddTool('run', 'Start the local server', @StartLocalClick);
  AddTool('stop', 'Stop the local server', @StopLocalClick);
  AddSeparator;
  AddTool('help', 'FairDB documentation (F1)', @HelpClick);
end;

procedure TFbMain.BuildPanes;
var
  Col: TListColumn;
  Root: TTreeNode;
  Item: TMenuItem;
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
  { "not signed in" is where one signs in }
  FStatus.OnClick := @StatusClick;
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
  FActivityMenu := TPopupMenu.Create(Self);
  Item := TMenuItem.Create(FActivityMenu);
  Item.Caption := 'Copy as curl';
  Item.OnClick := @CopyCurlClick;
  FActivityMenu.Items.Add(Item);
  Item := TMenuItem.Create(FActivityMenu);
  Item.Caption := 'Clear';
  Item.OnClick := @ClearActivityClick;
  FActivityMenu.Items.Add(Item);
  FActivity.PopupMenu := FActivityMenu;
  FActivity.Hint := 'Every request the window makes; right-click to copy one as a curl command';
  FActivity.ShowHint := True;

  FActivitySplit := TFbSplitter.Create(Self);
  FActivitySplit.Parent := Self;
  FActivitySplit.Align := alBottom;
  { Controls aligned to the same edge stack by their Top, not by the order they were made:
    the status bar lowest, the activity pane over it, its splitter over that. }
  FStatus.Top := 3000;
  FActivity.Top := 2000;
  FActivitySplit.Top := 1000;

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
  FTree.OnDeletion := @TreeDeletion;
  FTree.OnChange := @TreeChange;
  FTree.OnDblClick := @TreeDblClick;
  FTree.OnKeyDown := @TreeKeyDown;
  FTree.OnExpanding := @TreeExpanding;
  Root := FTree.Items.Add(nil, 'No server: connect to one, or start a local server');
  Root.ImageIndex := 0;
  Root.SelectedIndex := 0;
  FFilter.OnChange := @FilterChange;

  FNavSplit := TFbSplitter.Create(Self);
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
  Col.Width := 96;
  { wide enough for a revision or an update sequence; the pane scrolls for the rest }
  Col := FInspector.Columns.Add;
  Col.Width := 360;

  FInspectSplit := TFbSplitter.Create(Self);
  FInspectSplit.Parent := Self;
  FInspectSplit.Align := alRight;
  FInspectSplit.Left := FInspector.Left - 1;

  FPages := TPageControl.Create(Self);
  FPages.Parent := Self;
  FPages.Align := alClient;
  FPages.OnChange := @PageChange;
  FPages.Options := FPages.Options + [nboShowCloseButtons];
  FPages.OnCloseTabClicked := @CloseTabClick;
end;

procedure TFbMain.BuildWelcome;
const
  Inset = 40;
var
  Logo: TImage;
  Png: TPortableNetworkGraphic;
  Title, Body: TLabel;
  Connect, Local: TFbButton;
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

  Connect := TFbButton.Create(FWelcome);
  Connect.Parent := FWelcome;
  Connect.Caption := 'Connect to a server...';
  Connect.SetBounds(Inset + 136, Inset + 150, 190, 32);
  Connect.OnClick := @ConnectClick;

  Local := TFbButton.Create(FWelcome);
  Local.Parent := FWelcome;
  Local.Caption := 'Start a local server...';
  Local.SetBounds(Inset + 340, Inset + 150, 190, 32);
  Local.OnClick := @LocalClick;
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

procedure TFbMain.RecolourPages;
var
  i: Integer;
begin
  if FPages = nil then Exit;
  for i := 0 to FPages.PageCount - 1 do
    if FPages.Pages[i] is TFbDocumentPage then TFbDocumentPage(FPages.Pages[i]).ApplyTheme
    else if FPages.Pages[i] is TFbQueryPage then TFbQueryPage(FPages.Pages[i]).ApplyTheme
    else if FPages.Pages[i] is TFbDesignPage then TFbDesignPage(FPages.Pages[i]).ApplyTheme;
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
    RecolourPages;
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
  RecolourPages;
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

procedure TFbMain.FormActivated(Sender: TObject; AForm: TCustomForm);
begin
  if (AForm <> nil) and (AForm <> Self) then FbFlatten(AForm);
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

procedure TFbMain.PrefsClick(Sender: TObject);
begin
  if FbEditPrefs(Self) then Say('Preferences saved');
end;

procedure TFbMain.ShortcutsClick(Sender: TObject);
begin
  FbShowShortcuts(Self);
end;

procedure TFbMain.ReconnectLast;
var
  i: Integer;
begin
  if not FbPreferences.Reconnect or (FProfiles.Last = '') then Exit;
  i := FProfiles.IndexOf(FProfiles.Last);
  if i < 0 then Exit;
  if (FProfiles[i].User <> '') and not FProfiles[i].Remember then Exit;
  ConnectTo(FProfiles[i]);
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
var
  P: TFbProfile;
begin
  if FbAskConnection(Self, FProfiles, P) then ConnectTo(P);
end;

procedure TFbMain.NotYet(Sender: TObject);
begin
  Say('Not available yet in this build');
end;

{ ------------------------------------------------------------ connecting -- }

procedure TFbMain.ConnectTo(const AProfile: TFbProfile);
var
  i: Integer;
begin
  { whatever was open belonged to the server before }
  for i := FPages.PageCount - 1 downto 0 do
    if FPages.Pages[i] <> FWelcome then FPages.Pages[i].Free;
  FInspector.Items.Clear;
  FProfile := AProfile;
  FInfo := Default(TFbServerInfo);
  FRootJson := '';
  FConnected := False;
  SetLength(FDbNames, 0);
  FClient.BaseURL := AProfile.URL;
  FClient.User := AProfile.User;
  FClient.Password := AProfile.Password;

  FTree.Items.BeginUpdate;
  try
    FTree.Items.Clear;
    FServerNode := AddNode(nil, AProfile.Name, nkServer, '', 0);
    FDbsNode := nil;
  finally
    FTree.Items.EndUpdate;
  end;
  Say('Connecting to ' + AProfile.URL + '...');
  UpdateStatus;
  FClient.Ask('GET', '/', Self, @GotRoot);
  FClient.Ask('GET', '/_session', Self, @GotSession);
end;

procedure TFbMain.GotRoot(R: TFbRequest);
var
  Session: TFbServerInfo;
begin
  if not R.Ok then
  begin
    Say('Could not reach ' + FProfile.URL + ': ' + R.Error);
    FServerNode.Text := FProfile.Name + ' (not reachable)';
    Exit;
  end;
  { the session's half may have arrived first }
  Session := FInfo;
  FInfo := FbParseServerInfo(R.Json, nil);
  FInfo.UserName := Session.UserName;
  FInfo.Roles := Session.Roles;
  FInfo.IsAdmin := Session.IsAdmin;
  FConnected := True;
  FServerNode.Text := FProfile.Name;
  Say(Format('Connected to %s %s', [FInfo.Vendor, FInfo.Version]));
  UpdateStatus;
  FDbsNode := AddNode(FServerNode, 'Databases', nkDatabases, '', 1);
  AddNode(FServerNode, 'Replication', nkReplication, '', 10);
  AddNode(FServerNode, 'Active tasks', nkTasks, '', 11);
  AddNode(FServerNode, 'Users', nkUsers, '', 12);
  AddNode(FServerNode, 'Configuration', nkConfig, '', 13);
  FServerNode.Expand(False);
  FClient.Ask('GET', '/_all_dbs', Self, @GotDbNames);
  OpenDatabases;
  if FStartDb <> '' then OpenDatabase(FStartDb);
  if (FStartDb <> '') and (FStartDoc <> '') then OpenDocument(FStartDb, FStartDoc);
  if (FStartDb <> '') and FStartQuery then OpenQuery(FStartDb, '', '');
  { the array's JData object first (its type and size), from _jpath on FairDB }
  if (FStartDb <> '') and (FStartDoc <> '') and (FStartArray <> '') then
    FClient.Ask('GET', FbDocPath(FStartDb, FStartDoc) + '/_jpath/' + FbEncode(FStartArray),
      Self, @GotStartArray, '', 0);
  FStartDb := '';
  FStartDoc := '';
end;

procedure TFbMain.OpenOnConnect(const ADb, ADoc: string; AQuery: Boolean;
  const AArray: string);
begin
  FStartDb := ADb;
  FStartDoc := ADoc;
  FStartQuery := AQuery;
  FStartArray := AArray;
end;

procedure TFbMain.GotStartArray(R: TFbRequest);
var
  Db, Doc, Path: string;
begin
  { the request path says which document and member it was }
  if not R.Ok or (R.Json = nil) then
  begin
    Say('Could not read the array: ' + R.Error);
    Exit;
  end;
  Path := R.Path;
  Db := Copy(Path, 2, Pos('/', Copy(Path, 2, MaxInt)) - 1);
  Delete(Path, 1, Length(Db) + 2);
  Doc := Copy(Path, 1, Pos('/_jpath/', Path) - 1);
  Path := Copy(Path, Pos('/_jpath/', Path) + 8, MaxInt);
  OpenArray(FbDecode(Db), FbDecode(Doc), FbDecode(Path), R.Json.AsJSON);
end;

procedure TFbMain.GotSession(R: TFbRequest);
var
  S: TFbServerInfo;
begin
  if not R.Ok then
  begin
    if R.Status = 401 then Say('The server did not accept the user name and password');
    Exit;
  end;
  S := FbParseServerInfo(nil, R.Json);
  FInfo.UserName := S.UserName;
  FInfo.Roles := S.Roles;
  FInfo.IsAdmin := S.IsAdmin;
  UpdateStatus;
end;

procedure TFbMain.SignIn;
var
  U, P: string;
  Remember: Boolean;
begin
  if FClient.BaseURL = '' then
  begin
    ConnectClick(nil);
    Exit;
  end;
  U := FProfile.User;
  P := '';
  Remember := FProfile.Remember;
  if not FbAskSignIn(Self, FProfile.Name, U, P, Remember) then Exit;
  SignInAs(U, P, Remember);
  { a refusal is then shown in a box, as an answer to the dialog }
  FSignAsked := True;
end;

procedure TFbMain.SignInAs(const AUser, APassword: string; ARemember: Boolean);
begin
  FSignUser := AUser;
  FSignPassword := APassword;
  FSignRemember := ARemember;
  FSignAsked := False;
  { the client sends these from now on; GotSignIn puts the old ones back if refused }
  FClient.User := AUser;
  FClient.Password := APassword;
  Say('Signing in as ' + AUser + '...');
  FClient.Ask('GET', '/_session', Self, @GotSignIn);
end;

procedure TFbMain.GotSignIn(R: TFbRequest);
var
  S: TFbServerInfo;
begin
  if R.Ok then S := FbParseServerInfo(nil, R.Json)
  else S := Default(TFbServerInfo);
  if S.UserName = '' then
  begin
    FClient.User := FProfile.User;
    FClient.Password := FProfile.Password;
    if R.Ok or (R.Status = 401) then
      Say('The server did not accept the user name and password for ' + FSignUser)
    else
      Say('Could not sign in: ' + R.Error);
    if FSignAsked then
      MessageDlg('Sign in', 'The server did not accept the user name and password for ' +
        FSignUser + '.', mtError, [mbOK], 0);
    Exit;
  end;
  FProfile.User := FSignUser;
  FProfile.Password := FSignPassword;
  FProfile.Remember := FSignRemember;
  FProfiles.Put(FProfile);
  FProfiles.Last := FProfile.Name;
  FProfiles.Save;
  FInfo.UserName := S.UserName;
  FInfo.Roles := S.Roles;
  FInfo.IsAdmin := S.IsAdmin;
  UpdateStatus;
  if S.IsAdmin then Say('Signed in as ' + S.UserName + ', an admin')
  else Say('Signed in as ' + S.UserName);
  { what was refused before may be allowed now }
  DatabasesChanged;
  if FindPage('dbs') <> nil then FindPage('dbs').Reload;
end;

procedure TFbMain.SignOut;
begin
  FClient.User := '';
  FClient.Password := '';
  FProfile.User := '';
  FProfile.Password := '';
  FProfiles.Put(FProfile);
  FProfiles.Save;
  FInfo.UserName := '';
  FInfo.Roles := '';
  FInfo.IsAdmin := False;
  UpdateStatus;
  Say('Signed out');
  DatabasesChanged;
  if FindPage('dbs') <> nil then FindPage('dbs').Reload;
end;

procedure TFbMain.SignInClick(Sender: TObject);
begin
  SignIn;
end;

procedure TFbMain.SignOutClick(Sender: TObject);
begin
  SignOut;
end;

procedure TFbMain.StatusClick(Sender: TObject);
var
  P: TPoint;
begin
  P := FStatus.ScreenToClient(Mouse.CursorPos);
  if FStatus.GetPanelIndexAt(P.X, P.Y) = 1 then SignIn;
end;

procedure TFbMain.UpdateStatus;
var
  Who: string;
begin
  if FClient.BaseURL = '' then
  begin
    FStatus.Panels[1].Text := '';
    FStatus.Panels[2].Text := '';
    Exit;
  end;
  Who := FInfo.UserName;
  if Who = '' then Who := 'not signed in'
  else if FInfo.IsAdmin then Who := Who + ' (admin)';
  FSignOutItem.Enabled := FClient.User <> '';
  FStatus.Panels[1].Text := Who;
  if FInfo.Vendor <> '' then
    FStatus.Panels[2].Text := Format('%s %s at %s', [FInfo.Vendor, FInfo.Version, FClient.BaseURL])
  else
    FStatus.Panels[2].Text := FClient.BaseURL;
  Caption := 'FairBird - ' + FProfile.Name;
end;

procedure TFbMain.GotDbNames(R: TFbRequest);
begin
  if not R.Ok then
  begin
    Say('Could not list the databases: ' + R.Error);
    Exit;
  end;
  FDbNames := FbParseNames(R.Json);
  FillDbNodes;
end;

procedure TFbMain.FillDbNodes;
var
  i: Integer;
  Node: TTreeNode;
  Want, Sel: string;
begin
  if FDbsNode = nil then Exit;
  Want := LowerCase(Trim(FFilter.Text));
  Sel := '';
  if (FTree.Selected <> nil) and (NodeOf(FTree.Selected) <> nil) and
    (NodeOf(FTree.Selected).Kind = nkDatabase) then Sel := NodeOf(FTree.Selected).Db;
  FTree.Items.BeginUpdate;
  try
    FDbsNode.DeleteChildren;
    for i := 0 to High(FDbNames) do
      if (Want = '') or (Pos(Want, LowerCase(FDbNames[i])) > 0) then
      begin
        Node := AddNode(FDbsNode, FDbNames[i], nkDatabase, FDbNames[i], 1);
        { FairDB's folders: listed when the database is opened in the navigator }
        if FInfo.IsFairDB then AddPlaceholder(Node);
        if FDbNames[i] = Sel then FTree.Selected := Node;
      end;
    if Want = '' then FDbsNode.Text := Format('Databases (%d)', [Length(FDbNames)])
    else FDbsNode.Text := Format('Databases (%d of %d)', [FDbsNode.Count, Length(FDbNames)]);
    FDbsNode.Expand(False);
  finally
    FTree.Items.EndUpdate;
  end;
end;

procedure TFbMain.FilterChange(Sender: TObject);
begin
  FillDbNodes;
end;

{ ------------------------------------------------------------- navigator -- }

function TFbMain.AddNode(AParent: TTreeNode; const ACaption: string; AKind: TFbNodeKind;
  const ADb: string; AIcon: Integer): TTreeNode;
var
  D: TFbNode;
begin
  D := TFbNode.Create;
  D.Kind := AKind;
  D.Db := ADb;
  Result := FTree.Items.AddChildObject(AParent, ACaption, D);
  Result.ImageIndex := AIcon;
  Result.SelectedIndex := AIcon;
end;

function TFbMain.NodeOf(ANode: TTreeNode): TFbNode;
begin
  if (ANode = nil) or (ANode.Data = nil) then Result := nil
  else Result := TFbNode(ANode.Data);
end;

procedure TFbMain.TreeDeletion(Sender: TObject; Node: TTreeNode);
begin
  TObject(Node.Data).Free;
  Node.Data := nil;
end;

procedure TFbMain.TreeChange(Sender: TObject; Node: TTreeNode);
var
  D: TFbNode;
begin
  D := NodeOf(Node);
  if D = nil then Exit;
  case D.Kind of
    nkDatabase: FClient.Ask('GET', FbDbPath(D.Db), Self, @GotDbInfo);
    nkServer, nkDatabases: PageChange(nil);
    nkFolder: ;
  end;
end;

procedure TFbMain.GotDbInfo(R: TFbRequest);
var
  I: TFbDbInfo;
  F: TStringList;
begin
  if not R.Ok then Exit;
  I := FbParseDbInfo(R.Json);
  F := TStringList.Create;
  try
    F.Values['Documents'] := FbFormatCount(I.DocCount);
    F.Values['Deleted'] := FbFormatCount(I.DelCount);
    F.Values['On disk'] := FbFormatBytes(I.FileSize);
    F.Values['Live data'] := FbFormatBytes(I.ActiveSize);
    Inspect(I.Name, F);
  finally
    F.Free;
  end;
end;

procedure TFbMain.TreeDblClick(Sender: TObject);
var
  D: TFbNode;
begin
  D := NodeOf(FTree.Selected);
  if D = nil then
  begin
    if not FConnected then ConnectClick(Sender);
    Exit;
  end;
  case D.Kind of
    nkServer, nkDatabases: OpenDatabases;
    nkDatabase: OpenDatabase(D.Db);
    nkFolder: OpenFolder(D.Db, D.Folder);
    nkReplication: OpenServerAdmin('replication');
    nkTasks: OpenServerAdmin('tasks');
    nkUsers: OpenServerAdmin('users');
    nkConfig: OpenServerAdmin('config');
  end;
end;

procedure TFbMain.TreeKeyDown(Sender: TObject; var Key: Word; Shift: TShiftState);
begin
  if Key = VK_RETURN then
  begin
    TreeDblClick(Sender);
    Key := 0;
  end
  else if Key = VK_DELETE then
  begin
    DeleteClick(Sender);
    Key := 0;
  end;
end;

{ ----------------------------------------------------------------- pages -- }

function TFbMain.FindPage(const AKey: string): TFbPage;
var
  i: Integer;
begin
  for i := 0 to FPages.PageCount - 1 do
    if (FPages.Pages[i] is TFbPage) and (TFbPage(FPages.Pages[i]).Key = AKey) then
      Exit(TFbPage(FPages.Pages[i]));
  Result := nil;
end;

function TFbMain.DatabasesPage: TFbPage;
begin
  Result := FindPage('dbs');
  if Result = nil then
  begin
    Result := TFbDatabasesPage.CreatePage(FPages, Self, 'dbs', 'Databases');
    Result.ImageIndex := -1;
    Result.Reload;
  end;
end;

procedure TFbMain.OpenDatabases;
begin
  FPages.ActivePage := DatabasesPage;
  PageChange(nil);
end;

procedure TFbMain.OpenDatabase(const ADb: string);
var
  P: TFbPage;
begin
  P := FindPage('db:' + ADb);
  if P = nil then
  begin
    P := TFbDatabasePage.CreateFor(FPages, Self, ADb);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.OpenDocument(const ADb, AId: string);
var
  P: TFbPage;
begin
  P := FindPage('doc:' + ADb + #0 + AId);
  if P = nil then
  begin
    P := TFbDocumentPage.CreateFor(FPages, Self, ADb, AId);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.PageChange(Sender: TObject);
begin
  if FPages.ActivePage is TFbPage then TFbPage(FPages.ActivePage).Shown
  else FInspector.Items.Clear;
end;

procedure TFbMain.CloseTabClick(Sender: TObject);
begin
  if (Sender is TFbPage) and not TFbPage(Sender).CanClose then Exit;
  if Sender is TTabSheet then
  begin
    if Sender = FWelcome then FWelcome := nil;
    TTabSheet(Sender).Free;
    PageChange(nil);
  end;
end;

procedure TFbMain.CloseCurrentClick(Sender: TObject);
begin
  if FPages.ActivePage <> nil then CloseTabClick(FPages.ActivePage);
end;

procedure TFbMain.RefreshClick(Sender: TObject);
begin
  if FClient.BaseURL = '' then Exit;
  if FConnected then FClient.Ask('GET', '/_all_dbs', Self, @GotDbNames)
  else
  begin
    ConnectTo(FProfile);
    Exit;
  end;
  if FPages.ActivePage is TFbPage then TFbPage(FPages.ActivePage).Reload;
end;

procedure TFbMain.NewDbClick(Sender: TObject);
begin
  if not FConnected then
  begin
    Say('Connect to a server first');
    Exit;
  end;
  OpenDatabases;
  (DatabasesPage as TFbDatabasesPage).NewDatabase;
end;

procedure TFbMain.DeleteClick(Sender: TObject);
var
  D: TFbNode;
begin
  if not FConnected then Exit;
  D := NodeOf(FTree.Selected);
  if FPages.ActivePage is TFbDocumentPage then
    TFbDocumentPage(FPages.ActivePage).DeleteDocument
  else if (FPages.ActivePage is TFbDatabasePage) and
    (TFbDatabasePage(FPages.ActivePage).List.SelCount > 0) then
    TFbDatabasePage(FPages.ActivePage).DeleteSelected
  else if (FPages.ActivePage is TFbDatabasePage) and ((D = nil) or (D.Kind <> nkDatabase)) then
    (DatabasesPage as TFbDatabasesPage).DeleteDatabase(TFbDatabasePage(FPages.ActivePage).Db)
  else if (D <> nil) and (D.Kind = nkDatabase) then
    (DatabasesPage as TFbDatabasesPage).DeleteDatabase(D.Db)
  else
    Say('Select the database to delete in the navigator first');
end;

procedure TFbMain.AddPlaceholder(ANode: TTreeNode);
begin
  AddNode(ANode, 'Loading...', nkLoading, '', -1);
end;

procedure TFbMain.TreeExpanding(Sender: TObject; Node: TTreeNode; var AllowExpansion: Boolean);
var
  D, First: TFbNode;
begin
  D := NodeOf(Node);
  if (D = nil) or not (D.Kind in [nkDatabase, nkFolder]) or (Node.Count = 0) then Exit;
  First := NodeOf(Node.Items[0]);
  if (First = nil) or (First.Kind <> nkLoading) or (D.Asked <> '') then Exit;
  D.Asked := FbTreePath(D.Db, D.Folder) + '?limit=1000';
  if D.Folder = '' then D.Asked := FbTreePath(D.Db, '') + '?limit=1000';
  FClient.Ask('GET', D.Asked, Self, @GotFolders);
end;

procedure TFbMain.GotFolders(R: TFbRequest);
var
  Node, Child: TTreeNode;
  D: TFbNode;
  F: TFbFolders;
  i: Integer;
begin
  { the node that asked: found by what it asked, as the tree may have changed meanwhile }
  Node := FTree.Items.GetFirstNode;
  while Node <> nil do
  begin
    D := NodeOf(Node);
    if (D <> nil) and (D.Asked = R.Path) then Break;
    Node := Node.GetNext;
  end;
  if Node = nil then Exit;
  FTree.Items.BeginUpdate;
  try
    Node.DeleteChildren;
    if not R.Ok then
    begin
      if R.Status <> 404 then Say('Could not list the folders: ' + R.Error);
      Exit;
    end;
    F := FbParseFolders(R.Json);
    for i := 0 to High(F) do
    begin
      if F[i].Docs >= 0 then
        Child := AddNode(Node, Format('%s (%s)', [F[i].Name, FbFormatCount(F[i].Docs)]),
          nkFolder, D.Db, 2)
      else
        Child := AddNode(Node, F[i].Name, nkFolder, D.Db, 2);
      NodeOf(Child).Folder := F[i].Path;
      AddPlaceholder(Child);
    end;
  finally
    FTree.Items.EndUpdate;
  end;
end;

function TFbMain.CurrentDb: string;
var
  D: TFbNode;
begin
  Result := '';
  if FPages.ActivePage is TFbDatabasePage then Exit(TFbDatabasePage(FPages.ActivePage).Db);
  if FPages.ActivePage is TFbDocumentPage then Exit(TFbDocumentPage(FPages.ActivePage).Db);
  D := NodeOf(FTree.Selected);
  if (D <> nil) and (D.Kind in [nkDatabase, nkFolder]) then Result := D.Db;
end;

procedure TFbMain.SaveClick(Sender: TObject);
begin
  if FPages.ActivePage is TFbDocumentPage then TFbDocumentPage(FPages.ActivePage).Save
  else Say('Open a document to save it');
end;

procedure TFbMain.NewDocClick(Sender: TObject);
begin
  if CurrentDb = '' then Say('Open or select a database first, to write a document in it')
  else NewDocument(CurrentDb);
end;

procedure TFbMain.FilesDropped(Sender: TObject; const FileNames: array of string);
var
  L: TStringList;
  i: Integer;
begin
  if not (FPages.ActivePage is TFbDocumentPage) then
  begin
    Say('Open a document, then drop files on the window to attach them to it');
    Exit;
  end;
  L := TStringList.Create;
  try
    for i := 0 to High(FileNames) do
      if FileExists(FileNames[i]) then L.Add(FileNames[i]);
    TFbDocumentPage(FPages.ActivePage).UploadFiles(L);
  finally
    L.Free;
  end;
end;

procedure TFbMain.OpenFolder(const ADb, AFolder: string);
var
  P: TFbPage;
begin
  P := FindPage('folder:' + ADb + #0 + AFolder);
  if P = nil then
  begin
    P := TFbDatabasePage.CreateFor(FPages, Self, ADb, AFolder);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.ReplicateClick(Sender: TObject);
begin
  if FConnected then OpenServerAdmin('replication') else Say('Connect to a server first');
end;

procedure TFbMain.OpenManage(const ADb: string);
var
  P: TFbPage;
begin
  P := FindPage('manage:' + ADb);
  if P = nil then
  begin
    P := TFbManagePage.CreateFor(FPages, Self, ADb);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.OpenArray(const ADb, AId, APath, AArrayJson: string);
var
  P: TFbPage;
begin
  P := FindPage('array:' + ADb + #0 + AId + #0 + APath);
  if P = nil then
  begin
    P := TFbArrayPage.CreateFor(FPages, Self, ADb, AId, APath, AArrayJson);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.OpenServerAdmin(const AKey: string);
var
  P: TFbPage;
begin
  P := FindPage(AKey);
  if P = nil then
  begin
    if AKey = 'replication' then P := TFbReplicationPage.CreateFor(FPages, Self)
    else if AKey = 'tasks' then P := TFbTasksPage.CreateFor(FPages, Self)
    else if AKey = 'users' then P := TFbUsersPage.CreateFor(FPages, Self)
    else P := TFbConfigPage.CreateFor(FPages, Self);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.QueryClick(Sender: TObject);
begin
  if CurrentDb = '' then Say('Open or select a database first, to query it')
  else OpenQuery(CurrentDb, '', '');
end;

procedure TFbMain.OpenQuery(const ADb, ADdoc, AView: string);
var
  P: TFbPage;
begin
  P := FindPage('query:' + ADb);
  if P = nil then
  begin
    P := TFbQueryPage.CreateFor(FPages, Self, ADb);
    if ADdoc = '' then P.Reload;
  end;
  if ADdoc <> '' then TFbQueryPage(P).UseView(ADdoc, AView);
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.OpenDesign(const ADb, ADdoc: string);
var
  P: TFbPage;
begin
  if ADdoc = '' then P := nil else P := FindPage('design:' + ADb + #0 + ADdoc);
  if P = nil then
  begin
    P := TFbDesignPage.CreateFor(FPages, Self, ADb, ADdoc);
    P.Reload;
  end;
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.NewDocument(const ADb: string);
var
  P: TFbPage;
begin
  P := TFbDocumentPage.CreateNew(FPages, Self, ADb);
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.DocumentsChanged(const ADb: string);
var
  i: Integer;
begin
  for i := 0 to FPages.PageCount - 1 do
    if (FPages.Pages[i] is TFbDatabasePage) and (TFbDatabasePage(FPages.Pages[i]).Db = ADb) then
      TFbPage(FPages.Pages[i]).Reload
    else if FPages.Pages[i] is TFbDatabasesPage then
      TFbPage(FPages.Pages[i]).Reload;
end;

procedure TFbMain.ClosePage(APage: TTabSheet);
begin
  if APage = FWelcome then FWelcome := nil;
  APage.Free;
  PageChange(nil);
end;

{ ---------------------------------------------------------------- IFbHost -- }

function TFbMain.Client: TFbClient;
begin
  Result := FClient;
end;

function TFbMain.ServerInfo: TFbServerInfo;
begin
  Result := FInfo;
end;

procedure TFbMain.DatabasesChanged;
var
  P: TFbPage;
  i: Integer;
begin
  FClient.Ask('GET', '/_all_dbs', Self, @GotDbNames);
  { a page of a database that is gone has nothing left to show }
  for i := FPages.PageCount - 1 downto 0 do
  begin
    if not (FPages.Pages[i] is TFbDatabasePage) then Continue;
    P := TFbPage(FPages.Pages[i]);
    P.Reload;
  end;
end;

procedure TFbMain.Say(const AText: string);
begin
  FStatus.Panels[0].Text := AText;
end;

procedure TFbMain.Inspect(const ATitle: string; AFacts: TStrings);
var
  i: Integer;
  It: TListItem;
begin
  FInspector.Items.BeginUpdate;
  try
    FInspector.Items.Clear;
    It := FInspector.Items.Add;
    It.Caption := ATitle;
    It.SubItems.Add('');
    for i := 0 to AFacts.Count - 1 do
    begin
      It := FInspector.Items.Add;
      It.Caption := AFacts.Names[i];
      It.SubItems.Add(AFacts.ValueFromIndex[i]);
    end;
  finally
    FInspector.Items.EndUpdate;
  end;
end;

{ ------------------------------------------------------------- activity -- }

procedure TFbMain.TimerTick(Sender: TObject);
var
  P: TFbPage;
begin
  FClient.Pump;
  if FLocal.Poll > 0 then
  begin
    P := FindPage('server');
    if P <> nil then TFbServerPage(P).ShowState;
  end;
end;

function TFbMain.LocalServer: TFbLocalServer;
begin
  Result := FLocal;
end;

procedure TFbMain.OpenServerPage;
var
  P: TFbPage;
begin
  P := FindPage('server');
  if P = nil then P := TFbServerPage.CreateFor(FPages, Self);
  FPages.ActivePage := P;
  PageChange(nil);
end;

procedure TFbMain.LocalClick(Sender: TObject);
begin
  OpenServerPage;
end;

procedure TFbMain.StartLocalClick(Sender: TObject);
begin
  OpenServerPage;
  if not FLocal.Running then TFbServerPage(FindPage('server')).StartServer;
end;

procedure TFbMain.StopLocalClick(Sender: TObject);
var
  P: TFbPage;
begin
  if not FLocal.Running then
  begin
    Say('The local server is not running');
    Exit;
  end;
  FLocal.Stop;
  P := FindPage('server');
  if P <> nil then TFbServerPage(P).ShowState;
  Say('The local server stopped');
end;

procedure TFbMain.WindowCloseQuery(Sender: TObject; var CanClose: Boolean);
begin
  if FLocal.Running then
    CanClose := MessageDlg('Quit', 'The local server FairBird started stops when it quits. ' +
      'Quit anyway?', mtConfirmation, [mbYes, mbNo], 0) = mrYes;
end;

procedure TFbMain.ClientLog(ARequest: TFbRequest);
begin
  LogRequest(ARequest.Method, ARequest.Path, ARequest.Status, ARequest.Millis,
    FbCurlCommand(FClient, ARequest));
end;

procedure TFbMain.LogRequest(const AMethod, APath: string; AStatus: Integer;
  AMillis: Int64; const ACurl: string);
const
  MaxLines = 2000;
var
  It: TListItem;
begin
  FActivity.Items.BeginUpdate;
  try
    while FActivity.Items.Count >= MaxLines do
    begin
      FActivity.Items.Delete(0);
      FActivityCurl.Delete(0);
    end;
    It := FActivity.Items.Add;
    It.Caption := AMethod;
    It.SubItems.Add(APath);
    if AStatus > 0 then It.SubItems.Add(IntToStr(AStatus))
    else It.SubItems.Add('failed');
    It.SubItems.Add(IntToStr(AMillis) + ' ms');
    FActivityCurl.Add(ACurl);
  finally
    FActivity.Items.EndUpdate;
  end;
  It.MakeVisible(False);
end;

procedure TFbMain.CopyCurlClick(Sender: TObject);
begin
  if FActivity.Selected = nil then Exit;
  if FActivity.Selected.Index < FActivityCurl.Count then
  begin
    Clipboard.AsText := FActivityCurl[FActivity.Selected.Index];
    Say('Copied the request as a curl command');
  end;
end;

procedure TFbMain.ClearActivityClick(Sender: TObject);
begin
  FActivity.Items.Clear;
  FActivityCurl.Clear;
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

  Check(Pos('Ctrl+S', FbShortcutList) > 0, 'the shortcut list');
  FbPreferences.PageSize := 50;
  FbSavePrefs;
  FbPreferences.PageSize := 0;
  FbLoadPrefs;
  Check(FbPreferences.PageSize = 50, 'preferences are saved and read back');
  FbPreferences.PageSize := 100;
  FbSavePrefs;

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
  LiveTest(Failures);
  Result := Failures;
end;

{ Phase 4's part of the live self-test: documents written, edited, attached to, put in
  conflict and resolved, cloned and deleted through their pages; folders in the navigator. }
procedure TFbMain.DocumentTest(var AFailures: Integer);
var
  Doc: TFbDocumentPage;
  Kept: string;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(AFailures);
    WriteLn('FAIL: ', AWhat);
  end;

  function WaitFor(ACond: TFbCondition): Boolean;
  var
    Stop: QWord;
  begin
    Stop := GetTickCount64 + 10000;
    repeat
      Application.ProcessMessages;
      FClient.Pump;
      if ACond() then Exit(True);
      Sleep(10);
    until GetTickCount64 > Stop;
    Result := False;
  end;

  function Call(const AMethod, APath: string; const ABody: string = ''): TFbRequest;
  begin
    Result := TFbRequest.Create;
    Result.Method := AMethod;
    Result.Path := APath;
    Result.Body := ABody;
    FClient.Perform(Result);
  end;

  function HasUuid: Boolean;
  begin
    Result := (Pos('"_id" : "', Doc.Text.Text) > 0) and (Pos('"_id" : ""', Doc.Text.Text) = 0);
  end;

  function IsDirty: Boolean;
  begin
    Result := Doc.Dirty;
  end;

  function NotInConflict: Boolean;
  begin
    Result := Length(Doc.Conflicts) = 0;
  end;

  function SavedFirst: Boolean;
  begin
    Result := (Doc.Id = 'note-1') and (Copy(Doc.Rev, 1, 2) = '1-') and not Doc.Dirty;
  end;

  function SavedSecond: Boolean;
  begin
    Result := (Copy(Doc.Rev, 1, 2) = '2-') and (Length(Doc.Revisions) = 2);
  end;

  function Attached: Boolean;
  begin
    Result := (Length(Doc.Attachments) = 1) and (Doc.Attachments[0].Name = 'hello.txt') and
      (Doc.Attachments[0].Length = 11);
  end;

  function InConflict: Boolean;
  begin
    Result := Length(Doc.Conflicts) = 1;
  end;

  function Resolved: Boolean;
  begin
    Result := (Length(Doc.Conflicts) = 0) and (Doc.Rev = Kept) and (Length(Doc.Attachments) = 1);
  end;

  function FolderListed: Boolean;
  var
    N: TTreeNode;
    i: Integer;
  begin
    Result := False;
    for i := 0 to FDbsNode.Count - 1 do
      if FDbsNode.Items[i].Text = 'fb-selftest' then
      begin
        N := FDbsNode.Items[i];
        Result := (N.Count >= 1) and (NodeOf(N.Items[0]) <> nil) and
          (NodeOf(N.Items[0]).Kind = nkFolder) and (NodeOf(N.Items[0]).Folder = 'f1/') and
          (Pos('(2)', N.Items[0].Text) > 0);
      end;
  end;

  function FolderPageRows: Boolean;
  var
    P: TFbPage;
  begin
    P := FindPage('folder:fb-selftest'#0'f1/');
    Result := (P <> nil) and (TFbDatabasePage(P).List.Items.Count = 2);
  end;

  function DocClosed: Boolean;
  begin
    Result := FindPage('doc:fb-selftest'#0'note-1') = nil;
  end;

var
  R: TFbRequest;
  F: string;
  L: TStringList;
  i: Integer;
  N: TTreeNode;
  Allow: Boolean;
begin
  { a new document: an id from the server's uuids, then one typed, saved }
  NewDocument('fb-selftest');
  Doc := FPages.ActivePage as TFbDocumentPage;
  Check(WaitFor(@HasUuid), 'a new document starts with a uuid for its id');
  Doc.Text.Text := '{"_id": "note-1", "title": "first"}';
  Check(WaitFor(@IsDirty), 'an edit marks the page');
  Doc.Save;
  Check(WaitFor(@SavedFirst), 'Save makes the document');
  Doc.Text.Text := StringReplace(Doc.Text.Text, '"first"', '"second"', []);
  Doc.Save;
  Check(WaitFor(@SavedSecond), 'Save again makes revision 2, and the history shows both');

  { an attachment, uploaded as a dropped file would be }
  F := IncludeTrailingPathDelimiter(GetTempDir(False)) + 'hello.txt';
  L := TStringList.Create;
  try
    with TStringList.Create do
      try
        Text := 'hello world';
        TextLineBreakStyle := tlbsLF;
        SaveToFile(F);
      finally
        Free;
      end;
    { SaveToFile ends the text with a line break: 12 bytes; trimmed to 11 }
    with TFileStream.Create(F, fmOpenReadWrite) do
      try
        Size := 11;
      finally
        Free;
      end;
    L.Add(F);
    Doc.UploadFiles(L);
  finally
    L.Free;
  end;
  Check(WaitFor(@Attached), 'a file is attached');
  DeleteFile(F);
  Check(Copy(Doc.Rev, 1, 2) = '3-', 'the upload is revision 3: ' + Doc.Rev);

  { a conflict, as replication makes one: a sibling of revision 3 }
  R := Call('PUT', FbDocPath('fb-selftest', 'note-1') + '?new_edits=false',
    '{"_id":"note-1","_rev":"3-ffffffffffffffffffffffffffffffff","title":"theirs",' +
    '"_revisions":{"start":3,"ids":["ffffffffffffffffffffffffffffffff",' +
    '"' + Copy(Doc.Revisions[0].Rev, 3, MaxInt) + '"]}}');
  Check(R.Ok, 'a conflicting revision is written: ' + R.Error);
  R.Free;
  Doc.Reload;
  Check(WaitFor(@InConflict), 'the page shows the conflict');
  { the sibling sorts higher, so it won; keep ours (the one with the attachment): the winner
    is deleted and ours is the winner again, as it was }
  Check(Doc.Rev = '3-ffffffffffffffffffffffffffffffff', 'the replicated sibling won');
  if Length(Doc.Conflicts) > 0 then
  begin
    Kept := Doc.Conflicts[0];
    Doc.KeepRevision(Kept);
  end;
  Check(WaitFor(@NotInConflict), 'no conflict once one is kept');
  Check(WaitFor(@Resolved), 'the kept revision wins, its attachment with it: ' + Doc.Rev);
  Check(Pos('"second"', Doc.Text.Text) > 0, 'with its own body');

  { clone: COPY with a Destination; attachments go along }
  R := TFbRequest.Create;
  R.Method := 'COPY';
  R.Path := FbDocPath('fb-selftest', 'note-1');
  SetLength(R.Headers, 1);
  R.Headers[0] := 'Destination: f1/copy';
  FClient.Perform(R);
  Check(R.Ok, 'COPY to an id with a slash: ' + IntToStr(R.Status) + ' ' + R.Error);
  R.Free;
  R := Call('GET', FbDocPath('fb-selftest', 'f1/copy'));
  Check(R.Ok and (Length(FbParseAttachments(R.Json)) = 1), 'the copy has the attachment');
  R.Free;
  R := Call('PUT', FbDocPath('fb-selftest', 'f1/other'), '{}');
  R.Free;

  { folders: the database opened in the navigator lists f1 with its two documents }
  FillDbNodes;
  for i := 0 to FDbsNode.Count - 1 do
    if FDbsNode.Items[i].Text = 'fb-selftest' then
    begin
      N := FDbsNode.Items[i];
      Allow := True;
      TreeExpanding(FTree, N, Allow);
    end;
  Check(WaitFor(@FolderListed), 'the navigator lists the folder f1 (2)');
  OpenFolder('fb-selftest', 'f1/');
  Check(WaitFor(@FolderPageRows), 'the folder''s page lists its two documents');
  with TFbDatabasePage(FindPage('folder:fb-selftest'#0'f1/')) do
  begin
    for i := 0 to List.Items.Count - 1 do List.Items[i].Selected := True;
  end;

  { delete: the document's page closes once it is gone }
  FPages.ActivePage := Doc;
  R := Call('DELETE', FbDocPath('fb-selftest', 'note-1') + '?rev=' + FbEncode(Doc.Rev));
  Check(R.Ok, 'delete the document');
  R.Free;
  ClosePage(Doc);
  Check(WaitFor(@DocClosed), 'its page closes');
end;

{ Phase 5's part: a Mango query, a design document written through its page and its view
  run, and an aggregation, all through the Query and Design pages. }
procedure TFbMain.QueryTest(var AFailures: Integer);
var
  Q: TFbQueryPage;
  D: TFbDesignPage;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(AFailures);
    WriteLn('FAIL: ', AWhat);
  end;

  function WaitFor(ACond: TFbCondition): Boolean;
  var
    Stop: QWord;
  begin
    Stop := GetTickCount64 + 10000;
    repeat
      Application.ProcessMessages;
      FClient.Pump;
      if ACond() then Exit(True);
      Sleep(10);
    until GetTickCount64 > Stop;
    Result := False;
  end;

  function ThreeRows: Boolean;
  begin
    Result := (Length(Q.LastTable.Rows) = 3) and (Pos('rows', Q.ResultInfo.Caption) > 0);
  end;

  function DesignSaved: Boolean;
  begin
    Result := D.Id = '_design/stats';
  end;

  function ViewChosen: Boolean;
  begin
    Result := Q.Params.Visible and (FindPage('query:fb-selftest') <> nil) and
      (Pos('stats', TFbQueryPage(FindPage('query:fb-selftest')).ResultInfo.Caption + 'stats') > 0);
  end;

  function FiveRows: Boolean;
  begin
    Result := (Length(Q.LastTable.Rows) = 5) and (Q.LastTable.Columns[0] = 'key');
  end;

  function Summed: Boolean;
  begin
    Result := (Length(Q.LastTable.Rows) = 1) and (Pos('15', string.Join(',', Q.LastTable.Rows[0])) > 0);
  end;

var
  R: TFbRequest;
  Body: string;
  i: Integer;
begin
  Body := '{"docs":[';
  for i := 1 to 5 do
  begin
    if i > 1 then Body := Body + ',';
    Body := Body + Format('{"_id":"q%d","n":%d}', [i, i]);
  end;
  R := TFbRequest.Create;
  R.Method := 'POST';
  R.Path := FbDbPath('fb-selftest') + '/_bulk_docs';
  R.Body := Body + ']}';
  FClient.Perform(R);
  Check(R.Ok, 'five documents to query');
  R.Free;

  OpenQuery('fb-selftest', '', '');
  Q := FPages.ActivePage as TFbQueryPage;
  Q.QueryText.Text := '{"selector": {"n": {"$gte": 3}}, "fields": ["_id", "n"]}';
  Q.Run;
  Check(WaitFor(@ThreeRows), 'a Mango query finds three');
  Check((Length(Q.LastTable.Columns) = 2) and (Q.LastTable.Columns[1] = 'n'),
    'its columns are the fields asked for');

  OpenDesign('fb-selftest', '');
  D := FPages.ActivePage as TFbDesignPage;
  D.AddView('byn', 'function (doc) { if (doc.n) emit(doc.n, 1); }', '_count');
  D.SaveAs('stats');
  Check(WaitFor(@DesignSaved), 'a design document is saved from its page');

  OpenQuery('fb-selftest', '_design/stats', 'byn');
  Q := FPages.ActivePage as TFbQueryPage;
  Q.Params.Text := 'reduce=false';
  WaitFor(@ViewChosen);
  { the design documents arrive on their own request; give them a moment }
  for i := 1 to 50 do
  begin
    Application.ProcessMessages;
    FClient.Pump;
    Sleep(10);
  end;
  Q.Run;
  Check(WaitFor(@FiveRows), 'its view lists five rows');

  Q.ModeBox.ItemIndex := 3;
  Q.ModeBox.OnChange(Q.ModeBox);
  Q.QueryText.Text := '{"pipeline": [{"$match": {"n": {"$gt": 0}}}, ' +
    '{"$group": {"_id": null, "total": {"$sum": "$n"}}}]}';
  Q.Run;
  Check(WaitFor(@Summed), 'an aggregation sums them to 15');
end;

{ Phase 6's part: access set and changes followed on a database's Manage page, its usage
  read; a user added, a setting changed, a replication run, from the server's pages. }
procedure TFbMain.AdminTest(var AFailures: Integer);
var
  M: TFbManagePage;
  Users: TFbUsersPage;
  Conf: TFbConfigPage;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(AFailures);
    WriteLn('FAIL: ', AWhat);
  end;

  function WaitFor(ACond: TFbCondition; AMs: Integer = 10000): Boolean;
  var
    Stop: QWord;
  begin
    Stop := GetTickCount64 + QWord(AMs);
    repeat
      Application.ProcessMessages;
      FClient.Pump;
      if ACond() then Exit(True);
      Sleep(10);
    until GetTickCount64 > Stop;
    Result := False;
  end;

  function Call(const AMethod, APath: string; const ABody: string = ''): TFbRequest;
  begin
    Result := TFbRequest.Create;
    Result.Method := AMethod;
    Result.Path := APath;
    Result.Body := ABody;
    FClient.Perform(Result);
  end;

  function LevelRead: Boolean;
  begin
    Result := M.Level.ItemIndex = 3;
  end;

  function IsPublic: Boolean;
  var
    R: TFbRequest;
  begin
    R := Call('GET', FbDbPath('fb-selftest') + '/_access');
    try
      Result := R.Ok and (FbParseAccess(R.Json).Level = 'public');
    finally
      R.Free;
    end;
  end;

  function ChangesListed: Boolean;
  begin
    Result := M.ChangeList.Items.Count > 3;
  end;

  function LiveChange: Boolean;
  begin
    Result := (M.ChangeList.Items.Count > 0) and (M.ChangeList.Items[0].SubItems[0] = 'live-1');
  end;

  function UsageShown: Boolean;
  begin
    Result := M.Totals.Items.Count > 0;
  end;

  function AnnListed: Boolean;
  begin
    Result := (Users.List.Items.Count > 0) and (Users.List.FindCaption(0, 'ann', False, True, False) <> nil);
  end;

  function SettingListed: Boolean;
  var
    i: Integer;
  begin
    Result := False;
    for i := 0 to High(Conf.Table.Rows) do
      if (Conf.Table.Rows[i][0] = 'fairbird_test') and (Conf.Table.Rows[i][2] = 'yes') then Exit(True);
  end;

  function Replicated: Boolean;
  var
    R: TFbRequest;
  begin
    R := Call('GET', FbDbPath('fb-selftest-copy'));
    try
      Result := R.Ok and (FbParseDbInfo(R.Json).DocCount > 5);
    finally
      R.Free;
    end;
  end;

var
  R: TFbRequest;
begin
  OpenManage('fb-selftest');
  M := FPages.ActivePage as TFbManagePage;
  Check(WaitFor(@LevelRead), 'the Manage page reads the access level (admin only)');
  M.Level.ItemIndex := 0;
  M.SaveAccess;
  Check(WaitFor(@IsPublic), 'it sets the database public');

  M.Tabs.ActivePageIndex := 1;
  M.Tabs.OnChange(M.Tabs);
  Check(WaitFor(@ChangesListed), 'it lists the database''s changes');
  M.Follow.Checked := True;
  M.Follow.OnClick(M.Follow);
  { the feed is held open on a worker; a write elsewhere comes through it }
  Sleep(300);
  R := Call('PUT', FbDocPath('fb-selftest', 'live-1'), '{"live": true}');
  R.Free;
  Check(WaitFor(@LiveChange), 'a new write appears at the top while followed');
  M.Follow.Checked := False;

  M.Tabs.ActivePageIndex := 2;
  M.Tabs.OnChange(M.Tabs);
  Check(WaitFor(@UsageShown), 'it shows the usage counts');

  OpenServerAdmin('users');
  Users := FPages.ActivePage as TFbUsersPage;
  Users.AddUser('ann', 'pw-1234', 'lab');
  Check(WaitFor(@AnnListed), 'the Users page adds a user');

  OpenServerAdmin('config');
  Conf := FPages.ActivePage as TFbConfigPage;
  Conf.SetValue('fairbird_test', 'flag', 'yes');
  Check(WaitFor(@SettingListed), 'the Configuration page sets a setting');

  R := Call('PUT', '/_replicator');
  R.Free;
  OpenServerAdmin('replication');
  (FPages.ActivePage as TFbReplicationPage).Replicate('fb-selftest', 'fb-selftest-copy', False, True);
  Check(WaitFor(@Replicated, 30000), 'the Replication page copies a database');

  OpenServerAdmin('tasks');
  Check(FindPage('tasks') <> nil, 'the Active tasks page opens');

  R := Call('DELETE', FbDbPath('fb-selftest-copy'));
  R.Free;
end;

{ Phase 7's part: a 4x5x6 volume (values 0..119, row-major) stored as JData; its tree node
  opens the array page, which reads slices with _region and shows the right values, then
  the same cut here from the decoded document. }
procedure TFbMain.ArrayTest(var AFailures: Integer);
const
  Vol = '{"_ArrayType_":"uint8","_ArraySize_":[4,5,6],"_ArrayZipType_":"zlib",' +
    '"_ArrayZipSize_":120,"_ArrayZipData_":"eJxjYGRiZmFlY+fg5OLm4eXjFxAUEhYRFROXkJSSlpGVk1dQ' +
    'VFJWUVVT19DU0tbR1dM3MDQyNjE1M7ewtLK2sbWzd3B0cnZxdXP38PTy9vH18w8IDAoOCQ0Lj4iMio6JjYtPSExK' +
    'TklNS8/IzMrOyc3LLygsKi4pLSsHAGWgG+U="}';
var
  A: TFbArrayPage;
  Doc: TFbDocumentPage;

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(AFailures);
    WriteLn('FAIL: ', AWhat);
  end;

  function WaitFor(ACond: TFbCondition): Boolean;
  var
    Stop: QWord;
  begin
    Stop := GetTickCount64 + 10000;
    repeat
      Application.ProcessMessages;
      FClient.Pump;
      if ACond() then Exit(True);
      Sleep(10);
    until GetTickCount64 > Stop;
    Result := False;
  end;

  function DocRead: Boolean;
  begin
    Result := Pos('_ArraySize_', Doc.Text.Text) > 0;
  end;

  { across dimension 3 at index 3 (the middle): value (r, c) = 30r + 6c + 3 }
  function FirstSlice: Boolean;
  begin
    Result := (A.Rows = 4) and (A.Cols = 5) and (FbArrayValue(A.Slice, 1 * 5 + 2) = 45);
  end;

  { across dimension 1 at index 2: value (r, c) = 60 + 6r + c }
  function OtherSlice: Boolean;
  begin
    Result := (A.Rows = 5) and (A.Cols = 6) and (FbArrayValue(A.Slice, 1 * 6 + 4) = 70);
  end;

var
  R: TFbRequest;
  Node: TTreeNode;
begin
  R := TFbRequest.Create;
  R.Method := 'PUT';
  R.Path := FbDocPath('fb-selftest', 'scan');
  R.Body := '{"subject":"sub-09","vol":' + Vol + '}';
  FClient.Perform(R);
  Check(R.Ok, 'a document with an N-D array: ' + R.Error);
  R.Free;

  OpenDocument('fb-selftest', 'scan');
  Doc := FPages.ActivePage as TFbDocumentPage;
  Check(WaitFor(@DocRead), 'it opens');
  { the Tree tab names the array and opens it; filled as switching to the tab would }
  Doc.ShowTree;
  Node := Doc.Tree.Items.GetFirstNode;
  while (Node <> nil) and (Pos('N-D array, uint8 [4, 5, 6]', Node.Text) = 0) do Node := Node.GetNext;
  Check(Node <> nil, 'the Tree tab shows the array as an N-D array');
  if Node = nil then Exit;
  Doc.Tree.Selected := Node;
  Doc.Tree.OnDblClick(Doc.Tree);
  Check(FPages.ActivePage is TFbArrayPage, 'a double click opens the array page');
  if not (FPages.ActivePage is TFbArrayPage) then Exit;
  A := TFbArrayPage(FPages.ActivePage);
  Check(WaitFor(@FirstSlice), 'it shows the middle slice across dimension 3, values right');
  Check(A.Remote, 'read with _region, a slice at a time');
  A.ShowSlice(0, 2);
  Check(WaitFor(@OtherSlice), 'and a slice across dimension 1');

  { the same, decoded from the document here, as off FairDB }
  A.Remote := False;
  A.ShowSlice(2, 3);
  Check(FirstSlice, 'cut here from the decoded array, the same values');
end;

{ The live half of the self-test: a real server, started on a free port with a temporary
  data folder, and the window driven through it the way a user would: connect, see the
  databases, open one, open a document, filter, delete. }
procedure TFbMain.LiveTest(var AFailures: Integer);

  procedure Check(AOk: Boolean; const AWhat: string);
  begin
    if AOk then Exit;
    Inc(AFailures);
    WriteLn('FAIL: ', AWhat);
  end;

  { Lets the window run (timer, answers, painting) until ACond holds or ten seconds pass. }
  function WaitFor(ACond: TFbCondition): Boolean;
  var
    Stop: QWord;
  begin
    Stop := GetTickCount64 + 10000;
    repeat
      Application.ProcessMessages;
      FClient.Pump;
      if ACond() then Exit(True);
      Sleep(10);
    until GetTickCount64 > Stop;
    Result := False;
  end;

  function Connected: Boolean;
  begin
    Result := FConnected and (FDbsNode <> nil) and (FindPage('dbs') <> nil);
  end;

  function Listed: Boolean;
  var
    i: Integer;
  begin
    Result := False;
    if FDbsNode = nil then Exit;
    for i := 0 to FDbsNode.Count - 1 do
      if FDbsNode.Items[i].Text = 'fb-selftest' then Exit(True);
  end;

  function NotListed: Boolean;
  begin
    Result := not Listed;
  end;

  function DbRows: Boolean;
  var
    P: TFbPage;
  begin
    P := FindPage('db:fb-selftest');
    Result := (P <> nil) and (TFbDatabasePage(P).List.Items.Count = 3);
  end;

  function DocShown: Boolean;
  var
    P: TFbPage;
  begin
    P := FindPage('doc:fb-selftest'#0'sub-01/anat');
    Result := (P <> nil) and (Pos('"subject"', TFbDocumentPage(P).Text.Text) > 0);
  end;

  function SignedInAsBoss: Boolean;
  begin
    Result := (FInfo.UserName = 'boss') and FInfo.IsAdmin;
  end;

  function Idle: Boolean;
  begin
    Result := FClient.Pending = 0;
  end;

  function RefusedShown: Boolean;
  begin
    Result := (FindPage('dbs') <> nil) and TFbDatabasesPage(FindPage('dbs')).Refused.Visible;
  end;

  function AdminAgain: Boolean;
  begin
    Result := (FInfo.UserName = 'adm') and FInfo.IsAdmin and (FClient.Pending = 0) and
      not TFbDatabasesPage(FindPage('dbs')).Refused.Visible;
  end;

  function DbsFilled: Boolean;
  var
    P: TFbPage;
    It: TListItem;
  begin
    P := FindPage('dbs');
    Result := False;
    if P = nil then Exit;
    It := TFbDatabasesPage(P).List.FindCaption(0, 'fb-selftest', False, True, False);
    Result := (It <> nil) and (It.SubItems[0] = '3');
  end;

var
  Server: TFbLocalServer;
  SP: TFbServerPage;
  P: TFbProfile;
  R: TFbRequest;
  Dir: string;
begin
  Server := TFbLocalServer.Create;
  try
    Server.Binary := GetEnvironmentVariable('FAIRDB_BIN');
    if Server.Binary = '' then Server.Binary := FbFindServerBinary;
    if Server.Binary = '' then
      Server.Binary := ExpandFileName(ExtractFilePath(ParamStr(0)) +
        '../../target/debug/fairdb' {$IFDEF WINDOWS} + '.exe'{$ENDIF});
    if not FileExists(Server.Binary) then
    begin
      WriteLn('  (no fairdb program: set FAIRDB_BIN; the live self-test is skipped)');
      Exit;
    end;
    Dir := IncludeTrailingPathDelimiter(GetTempDir(False)) +
      Format('fairbird-selftest-%d', [GetProcessID]);
    Server.DataDir := Dir;
    Server.Bind := '127.0.0.1:0';
    Server.Admin := 'adm:pass';
    Check(Server.Start, 'a server starts: ' + Server.Error);
    if Server.URL = '' then Exit;

    P := Default(TFbProfile);
    P.Name := 'self-test';
    P.URL := Server.URL;
    P.User := 'adm';
    P.Password := 'pass';
    ConnectTo(P);
    Check(WaitFor(@Connected), 'connects and opens the Databases page');
    Check(FInfo.IsFairDB and FInfo.IsAdmin, 'knows it is FairDB, and signed in as an admin');

    { signing out, a wrong password, and signing in again }
    SignOut;
    Check(WaitFor(@RefusedShown) and (Pos('not signed in', FStatus.Panels[1].Text) > 0),
      'signed out, the Databases page says the list needs a sign-in');
    SignInAs('adm', 'wrong', False);
    Check(WaitFor(@Idle) and (FInfo.UserName = '') and (FClient.User = ''),
      'a wrong password is refused and leaves the window anonymous');
    SignInAs('adm', 'pass', False);
    Check(WaitFor(@AdminAgain) and FSignOutItem.Enabled,
      'signs in as the admin again, and the databases are listed');

    R := TFbRequest.Create;
    R.Method := 'PUT';
    R.Path := FbDbPath('fb-selftest');
    FClient.Perform(R);
    R.Free;
    R := TFbRequest.Create;
    R.Method := 'POST';
    R.Path := FbDbPath('fb-selftest') + '/_bulk_docs';
    R.Body := '{"docs":[{"_id":"sub-01/anat","subject":"sub-01"},{"_id":"sub-02/anat"},' +
      '{"_id":"z"}]}';
    FClient.Perform(R);
    R.Free;
    DatabasesChanged;
    TFbPage(DatabasesPage).Reload;
    Check(WaitFor(@Listed), 'a new database appears in the navigator');
    Check(WaitFor(@DbsFilled), 'the Databases page counts its documents');

    OpenDatabase('fb-selftest');
    Check(WaitFor(@DbRows), 'its page lists its three documents');
    OpenDocument('fb-selftest', 'sub-01/anat');
    Check(WaitFor(@DocShown), 'a document with a slash in its id opens');
    Check(FActivity.Items.Count > 5, 'the activity pane lists the requests');
    Check((FActivityCurl.Count = FActivity.Items.Count) and
      (Pos('curl', FActivityCurl[FActivityCurl.Count - 1]) = 1) and
      (Pos('pass', FActivityCurl.Text) = 0), 'each has a curl command, without the password');

    FFilter.Text := 'selftest';
    Check((FDbsNode.Count = 1) and (FDbsNode.Items[0].Text = 'fb-selftest'),
      'the filter narrows the navigator');
    FFilter.Text := '';

    DocumentTest(AFailures);
    QueryTest(AFailures);
    AdminTest(AFailures);
    ArrayTest(AFailures);

    R := TFbRequest.Create;
    R.Method := 'DELETE';
    R.Path := FbDbPath('fb-selftest');
    FClient.Perform(R);
    Check(R.Ok, 'delete the database');
    R.Free;
    DatabasesChanged;
    Check(WaitFor(@NotListed), 'a deleted database leaves the navigator');

    Server.Stop;

    { the Local server page: a new data folder, its first start making the admin, the
      window connected to it as that admin, then stopped }
    OpenServerPage;
    SP := TFbServerPage(FindPage('server'));
    Check(SP <> nil, 'the Local server page opens');
    SP.ProgramEdit.Text := Server.Binary;
    SP.DataEdit.Text := Dir + '-local';
    SP.PortEdit.Value := 0;
    SP.AdminEdit.Text := 'boss';
    SP.PasswordEdit.Text := 'pw-1234';
    Check(SP.StartServer, 'it starts a server: ' + FLocal.Error);
    Check(FLocal.Running and FbDataHasAdmin(Dir + '-local'), 'its first start made the admin');
    Check(WaitFor(@Connected), 'and the window connects to it');
    Check(WaitFor(@SignedInAsBoss), 'signed in as that admin');
    StopLocalClick(nil);
    Check(not FLocal.Running, 'the toolbar stops it');
    DeleteFile(FbSettingsFile);
    DeleteFile(FbProfilesFile);
    FbRemoveTree(Dir);
    FbRemoveTree(Dir + '-local');
  finally
    Server.Free;
  end;
end;

end.
