{ FairBird - what every tab has in common.

  A page is a tab with a key that says what it shows ('dbs', 'db:study', 'doc:study/sub-01'),
  so opening the same thing twice brings the tab forward instead of making a second one.  It
  reaches the rest of the window through IFbHost: the client to ask with, and the few things
  a page can ask the window to do (open another page, say something in the status bar, know
  that the list of databases changed).

  When a page closes it tells the client to forget it, so an answer still on its way is not
  delivered to a page that is gone.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbpage;

{$mode objfpc}{$H+}
{$interfaces corba}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Buttons, Graphics, Forms,
  fbclient, fbapi, fbconn, fbserver, fbflat;

type
  IFbHost = interface
    function Client: TFbClient;
    function ServerInfo: TFbServerInfo;
    procedure OpenDatabase(const ADb: string);
    procedure OpenDocument(const ADb, AId: string);
    { A database's page showing only the documents under AFolder ('sub-01/'). }
    procedure OpenFolder(const ADb, AFolder: string);
    { The Query page of ADb; with ADdoc and AView, showing that view. }
    procedure OpenQuery(const ADb, ADdoc, AView: string);
    { A design document's page ('_design/x'), or a new one's when ADdoc is ''. }
    procedure OpenDesign(const ADb, ADdoc: string);
    { A database's Manage page: access, changes, usage, sizes, maintenance. }
    procedure OpenManage(const ADb: string);
    { An N-D array's page: the JData array at APath ('$.vol') of a document, AArrayJson its
      JData object as text. }
    procedure OpenArray(const ADb, AId, APath, AArrayJson: string);
    { A new document's page, for ADb. }
    procedure NewDocument(const ADb: string);
    { Documents of ADb were written or deleted: its pages read their lists again. }
    procedure DocumentsChanged(const ADb: string);
    { Closes APage (after it was asked whether it may). }
    procedure ClosePage(APage: TTabSheet);
    { The databases were created or deleted: the navigator lists them again. }
    procedure DatabasesChanged;
    procedure Say(const AText: string);
    { Facts about what the page has selected, for the inspector: name=value lines. }
    procedure Inspect(const ATitle: string; AFacts: TStrings);
    { The server FairBird runs on this computer (stopped until started). }
    function LocalServer: TFbLocalServer;
    procedure ConnectTo(const AProfile: TFbProfile);
    { Asks for a user name and password and signs in to the server with them. }
    procedure SignIn;
  end;

  TFbPage = class(TTabSheet)
  private
    FKey: string;
  protected
    FHost: IFbHost;
    FBar: TPanel;
    { A button on the page's own bar, left to right in the order they are made. }
    function AddButton(const ACaption, AHint: string; AClick: TNotifyEvent): TFbButton;
    { Puts AControl on the bar after what is there. }
    procedure AddToBar(AControl: TControl);
    { A page whose key changes (a new document, once saved, is that document). }
    procedure SetKey(const AKey: string);
    function Ask(const AMethod, APath: string; AOnDone: TFbDoneEvent;
      const ABody: RawByteString = ''; ATag: PtrInt = 0): TFbRequest;
  public
    constructor CreatePage(AOwner: TPageControl; AHost: IFbHost; const AKey, ACaption: string);
      virtual;
    destructor Destroy; override;
    procedure AfterConstruction; override;
    { Asks the server again for what the page shows. }
    procedure Reload; virtual; abstract;
    { The page became the one shown: it tells the inspector about itself. }
    procedure Shown; virtual;
    { Whether the page may close: one with edits not saved asks first. }
    function CanClose: Boolean; virtual;
    property Key: string read FKey;
  end;

{ Fills AList (a report-style list view) with ATable: its columns, then its rows. }
procedure FbFillList(AList: TListView; const ATable: TFbTable; AFirstWidth: Integer = 220;
  AOtherWidth: Integer = 140);

{ A report-style list view filling AParent, read-only, whole rows selected. }
function FbMakeList(AOwner: TComponent; AParent: TWinControl): TListView;

implementation

procedure FbFillList(AList: TListView; const ATable: TFbTable; AFirstWidth, AOtherWidth: Integer);
var
  i, j: Integer;
  Col: TListColumn;
  It: TListItem;
begin
  AList.Items.BeginUpdate;
  try
    AList.Items.Clear;
    if AList.Columns.Count <> Length(ATable.Columns) then
    begin
      AList.Columns.Clear;
      for j := 0 to High(ATable.Columns) do
      begin
        Col := AList.Columns.Add;
        if j = 0 then Col.Width := AFirstWidth else Col.Width := AOtherWidth;
      end;
    end;
    for j := 0 to High(ATable.Columns) do AList.Columns[j].Caption := ATable.Columns[j];
    for i := 0 to High(ATable.Rows) do
    begin
      It := AList.Items.Add;
      if Length(ATable.Rows[i]) = 0 then Continue;
      It.Caption := Copy(ATable.Rows[i][0], 1, 300);
      for j := 1 to High(ATable.Rows[i]) do It.SubItems.Add(Copy(ATable.Rows[i][j], 1, 300));
    end;
  finally
    AList.Items.EndUpdate;
  end;
end;

function FbMakeList(AOwner: TComponent; AParent: TWinControl): TListView;
begin
  Result := TListView.Create(AOwner);
  Result.Parent := AParent;
  Result.Align := alClient;
  Result.ViewStyle := vsReport;
  Result.ReadOnly := True;
  Result.RowSelect := True;
end;

constructor TFbPage.CreatePage(AOwner: TPageControl; AHost: IFbHost;
  const AKey, ACaption: string);
begin
  inherited Create(AOwner);
  PageControl := AOwner;
  FHost := AHost;
  FKey := AKey;
  Caption := ACaption;
  FBar := TPanel.Create(Self);
  FBar.Parent := Self;
  FBar.Align := alTop;
  FBar.Height := 38;
  FBar.BevelOuter := bvNone;
  FBar.ParentColor := True;
end;

destructor TFbPage.Destroy;
begin
  if FHost <> nil then FHost.Client.Forget(Self);
  inherited Destroy;
end;

{ Once the page's own constructor has built everything in it. }
procedure TFbPage.AfterConstruction;
begin
  inherited AfterConstruction;
  FbFlatten(Self);
end;

procedure TFbPage.Shown;
begin
end;

function TFbPage.CanClose: Boolean;
begin
  Result := True;
end;

procedure TFbPage.SetKey(const AKey: string);
begin
  FKey := AKey;
end;

function TFbPage.AddButton(const ACaption, AHint: string; AClick: TNotifyEvent): TFbButton;
begin
  Result := TFbButton.Create(Self);
  AddToBar(Result);
  Result.Caption := ACaption;
  Result.Hint := AHint;
  Result.ShowHint := AHint <> '';
  Result.OnClick := AClick;
  Result.AutoSize := True;
  Result.Constraints.MinWidth := 72;
end;

procedure TFbPage.AddToBar(AControl: TControl);
begin
  { Aligned to the left, each after the last: the bar lays them out at their real sizes,
    which an auto-sized button only knows once it has been measured. }
  AControl.Parent := FBar;
  AControl.Align := alLeft;
  AControl.Left := 300 * FBar.ControlCount;
  AControl.BorderSpacing.Left := 6;
  AControl.BorderSpacing.Top := 5;
  AControl.BorderSpacing.Bottom := 5;
end;

function TFbPage.Ask(const AMethod, APath: string; AOnDone: TFbDoneEvent;
  const ABody: RawByteString; ATag: PtrInt): TFbRequest;
begin
  Result := FHost.Client.Ask(AMethod, APath, Self, AOnDone, ABody, ATag);
end;

end.
