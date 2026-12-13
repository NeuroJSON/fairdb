{ FairBird - a document's page.

  For now it shows the document as the server keeps it, indented, with keys and values in
  their own colours (fbjsonsyn), and its revision in the inspector.  Editing, revisions,
  conflicts and attachments come next; the page is where they will live.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbdocpage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Clipbrd,
  fpjson, SynEdit, fbpage, fbclient, fbapi, fbjsonsyn, fbtheme;

type
  TFbDocumentPage = class(TFbPage)
  private
    FDb, FId: string;
    FRev: string;
    FSize: Integer;
    FEdit: TSynEdit;
    FSyn: TFbJsonSyn;
    procedure GotDoc(R: TFbRequest);
    procedure ReloadClick(Sender: TObject);
    procedure CopyClick(Sender: TObject);
  public
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb, AId: string);
    procedure Reload; override;
    procedure Shown; override;
    { Colours the editor for the current theme. }
    procedure ApplyTheme;
    property Text: TSynEdit read FEdit;
  end;

implementation

constructor TFbDocumentPage.CreateFor(AOwner: TPageControl; AHost: IFbHost;
  const ADb, AId: string);
begin
  inherited CreatePage(AOwner, AHost, 'doc:' + ADb + #0 + AId, AId);
  FDb := ADb;
  FId := AId;
  AddButton('Refresh', 'Read the document again (F5)', @ReloadClick);
  AddButton('Copy JSON', 'Copy the document to the clipboard', @CopyClick);

  FSyn := TFbJsonSyn.Create(Self);
  FEdit := TSynEdit.Create(Self);
  FEdit.Parent := Self;
  FEdit.Align := alClient;
  FEdit.ReadOnly := True;
  FEdit.Highlighter := FSyn;
  FEdit.Gutter.Visible := True;
  FEdit.Font.Name := 'Monospace';
  {$IFDEF WINDOWS}
  FEdit.Font.Name := 'Consolas';
  {$ENDIF}
  {$IFDEF DARWIN}
  FEdit.Font.Name := 'Menlo';
  {$ENDIF}
  FEdit.Font.Height := -13;
  FEdit.TabWidth := 2;
  ApplyTheme;
end;

procedure TFbDocumentPage.ApplyTheme;
var
  i: Integer;
begin
  FEdit.Color := FbBlend(FbBase, FbText, 4);
  FEdit.Font.Color := FbText;
  FEdit.Gutter.Color := FbBase;
  FEdit.LineHighlightColor.Background := clNone;
  if FbCurrentTheme = ftSystem then
  begin
    FEdit.Color := clWindow;
    FEdit.Font.Color := clWindowText;
    FEdit.Gutter.Color := clBtnFace;
    FSyn.Recolour(clWindow, clWindowText, clHighlight);
  end
  else
    FSyn.Recolour(FEdit.Color, FbText, FbAccent);
  { The gutter's parts (line numbers, change marks, the separator) carry colours of their
    own; left alone they are a white and a black strip on a dark page. }
  for i := 0 to FEdit.Gutter.Parts.Count - 1 do
  begin
    FEdit.Gutter.Parts[i].MarkupInfo.Background := FEdit.Gutter.Color;
    FEdit.Gutter.Parts[i].MarkupInfo.Foreground := FbBlend(FEdit.Gutter.Color, FEdit.Font.Color, 55);
  end;
end;

procedure TFbDocumentPage.Reload;
begin
  Ask('GET', FbDocPath(FDb, FId), @GotDoc);
end;

procedure TFbDocumentPage.GotDoc(R: TFbRequest);
var
  O: TJSONObject;
begin
  if not R.Ok then
  begin
    FEdit.Text := '';
    FHost.Say(Format('Could not read "%s": %s', [FId, R.Error]));
    Exit;
  end;
  FSize := Length(R.Response);
  O := R.JsonObject;
  if O <> nil then
  begin
    FRev := '';
    if O.Find('_rev') <> nil then FRev := O.Strings['_rev'];
    FEdit.Text := O.FormatJSON([], 2);
  end
  else
    FEdit.Text := R.Response;
  if PageControl.ActivePage = Self then Shown;
end;

procedure TFbDocumentPage.Shown;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    F.Values['Database'] := FDb;
    F.Values['Revision'] := FRev;
    F.Values['Size'] := FbFormatBytes(FSize);
    FHost.Inspect(FId, F);
  finally
    F.Free;
  end;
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

end.
