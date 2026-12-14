unit fbflat;

{ FairBird - the flat look.

  The widget set draws its controls with raised and sunken edges.  FairBird draws flat
  ones instead: one thin line in the theme's colours, nothing that pretends to stand out
  of the screen or sink into it.

  TFbButton is the button of the pages' bars: a speed button that paints itself, a light
  field with a thin outline, the accent's tint under the pointer and when pressed.  It
  follows the theme because it mixes its colours from FbBase, FbText and FbAccent each
  time it paints.

  FbFlatten takes the bevels off panels and status bar fields, and the sunken borders off
  lists, trees, grids, editors and text boxes, in a control and everything inside it.  The
  main window runs it on each page as it is shown and on each form as it opens, so pages
  and dialogs built later get it too.  What only the widget set draws (tabs, scroll bars,
  check boxes, a dialog's OK and Cancel) keeps its own look.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Types, Controls, StdCtrls, ExtCtrls, ComCtrls, Buttons, Graphics,
  Grids, Forms, SynEdit;

type
  TFbButton = class(TSpeedButton)
  protected
    procedure Paint; override;
    procedure CalculatePreferredSize(var PreferredWidth, PreferredHeight: Integer;
      WithThemeSpace: Boolean); override;
  public
    constructor Create(AOwner: TComponent); override;
  end;

  { A splitter with no grip and no edges: the gap between two panes, which the pointer
    shows can be dragged. }
  TFbSplitter = class(TSplitter)
  protected
    procedure Paint; override;
  end;

procedure FbFlatten(ARoot: TWinControl);

implementation

uses
  fbtheme;

type
  TWinAccess = class(TWinControl);

constructor TFbButton.Create(AOwner: TComponent);
begin
  inherited Create(AOwner);
  Flat := True;
  Transparent := False;
end;

procedure TFbButton.CalculatePreferredSize(var PreferredWidth, PreferredHeight: Integer;
  WithThemeSpace: Boolean);
var
  Size: TSize;
begin
  Canvas.Font := Font;
  Size := Canvas.TextExtent(Caption);
  PreferredWidth := Size.cx + 2 * Scale96ToFont(12);
  PreferredHeight := Size.cy + 2 * Scale96ToFont(5);
end;

procedure TFbButton.Paint;
var
  R: TRect;
  Back, Line, Ink: TColor;
  Style: TTextStyle;
begin
  R := ClientRect;
  if not Enabled then
  begin
    Back := FbBase;
    Line := FbBlend(FbBase, FbText, 18);
    Ink := FbBlend(FbBase, FbText, 45);
  end
  else if FState in [bsDown, bsExclusive] then
  begin
    Back := FbBlend(FbBase, FbAccent, 34);
    Line := FbAccent;
    Ink := FbText;
  end
  else if MouseInControl then
  begin
    Back := FbBlend(FbBase, FbAccent, 16);
    Line := FbAccent;
    Ink := FbText;
  end
  else
  begin
    Back := FbBlend(FbBase, FbText, 4);
    Line := FbBlend(FbBase, FbText, 30);
    Ink := FbText;
  end;
  Canvas.Brush.Style := bsSolid;
  Canvas.Brush.Color := Back;
  Canvas.Pen.Color := Line;
  Canvas.Pen.Width := 1;
  Canvas.Rectangle(R);
  Canvas.Font := Font;
  Canvas.Font.Color := Ink;
  Canvas.Brush.Style := bsClear;
  Style := Canvas.TextStyle;
  Style.Alignment := taCenter;
  Style.Layout := tlCenter;
  Style.SingleLine := True;
  Style.Clipping := True;
  Style.Opaque := False;
  Canvas.TextRect(R, R.Left, R.Top, Caption, Style);
end;

procedure TFbSplitter.Paint;
begin
  Canvas.Brush.Style := bsSolid;
  Canvas.Brush.Color := FbBase;
  Canvas.FillRect(ClientRect);
end;

procedure FbFlatten(ARoot: TWinControl);
var
  i, j: Integer;
  C: TControl;
begin
  if ARoot = nil then Exit;
  for i := 0 to ARoot.ControlCount - 1 do
  begin
    C := ARoot.Controls[i];
    if C is TPanel then
    begin
      TPanel(C).BevelOuter := bvNone;
      TPanel(C).BevelInner := bvNone;
    end
    else if C is TStatusBar then
    begin
      for j := 0 to TStatusBar(C).Panels.Count - 1 do
        TStatusBar(C).Panels[j].Bevel := pbNone;
    end
    else if C is TSplitter then
      TSplitter(C).Beveled := False
    else if (C is TSpeedButton) and not (C is TFbButton) then
      TSpeedButton(C).Flat := True
    else if C is TToolBar then
    begin
      TToolBar(C).Flat := True;
      TToolBar(C).EdgeBorders := [];
    end
    else if (C is TCustomListView) or (C is TCustomTreeView) or (C is TCustomListBox) or
      (C is TCustomGrid) or (C is TCustomSynEdit) or (C is TCustomEdit) then
      TWinAccess(C).BorderStyle := bsNone;
    if C is TWinControl then FbFlatten(TWinControl(C));
  end;
end;

end.
