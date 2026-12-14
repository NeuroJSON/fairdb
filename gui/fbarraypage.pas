{ FairBird - an N-D array's page: look at it a slice at a time.

  A document's JData array (its _ArrayType_ and _ArraySize_) opens here from the document's
  Tree tab.  A 2-D array is an image; one of three or more dimensions is shown one slice at a
  time, across the dimension chosen, with a slider for each dimension not on screen.  A 1-D
  array is a line.  The colour map and its range are chosen below; the value under the
  pointer is shown with its indices.

  On FairDB each slice is asked for on its own (_region, raw bytes): a volume of a gigabyte
  shows its first slice at once, and moving the slider reads only the tiles the new slice
  meets.  Elsewhere the array is decoded from the document (inline data, or zlib-compressed
  base64) and sliced here.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbarraypage;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Math, Controls, ComCtrls, ExtCtrls, StdCtrls, Forms, Graphics, Dialogs,
  IntfGraphics, FPImage, GraphType, fpjson, jsonparser,
  fbpage, fbclient, fbapi, fbjd, fbtheme;

type
  TFbArrayPage = class(TFbPage)
  private
    FDb, FId, FPath: string;
    FType: string;
    FDims: array of Integer;
    FSource: TJSONObject;     // the array's JData object, for decoding it here
    FWhole: TFbArray;         // decoded here (not on FairDB)
    FHaveWhole, FRemote: Boolean;
    FSlice: TFbArray;         // what is on screen: rows x cols (or a line)
    FRows, FCols: Integer;
    FShown: array[0..1] of Integer;  // the dimensions on screen
    FIndex: array of Integer;        // the index along each dimension not on screen
    FAcross: TComboBox;
    FMap: TComboBox;
    FAuto: TCheckBox;
    FLow, FHigh: Double;
    FSliders: TPanel;
    FBox: TPaintBox;
    FInfo, FHover: TLabel;
    FImage: TBitmap;
    FAsking: Boolean;
    FPending: Boolean;
    procedure Layout;
    procedure SliderChange(Sender: TObject);
    procedure AcrossChange(Sender: TObject);
    procedure MapChange(Sender: TObject);
    procedure BoxPaint(Sender: TObject);
    procedure BoxMove(Sender: TObject; Shift: TShiftState; X, Y: Integer);
    procedure SaveClick(Sender: TObject);
    procedure GotSlice(R: TFbRequest);
    procedure AskSlice;
    procedure SliceHere;
    procedure Render;
    function RegionSpec: string;
    function ImageRect: TRect;
  public
    { AArrayJson: the array's JData object as text (its type, size and, off FairDB, data). }
    constructor CreateFor(AOwner: TPageControl; AHost: IFbHost; const ADb, AId, APath,
      AArrayJson: string);
    destructor Destroy; override;
    procedure Reload; override;
    procedure Shown; override;
    property Slice: TFbArray read FSlice;
    { Whether slices are asked of the server (_region) rather than cut here. }
    property Remote: Boolean read FRemote write FRemote;
    property Rows: Integer read FRows;
    property Cols: Integer read FCols;
    property LowValue: Double read FLow;
    property HighValue: Double read FHigh;
    { Shows the slice at AIndex along the dimension AAcross (for a 3-D or larger array). }
    procedure ShowSlice(AAcross, AIndex: Integer);
  end;

{ A colour for AValue in [0, 1] from the colour map AMap (0 gray, 1 hot, 2 jet, 3 viridis). }
function FbColourMap(AMap: Integer; AValue: Double): TFPColor;

implementation

const
  MapNames: array[0..3] of string = ('gray', 'hot', 'jet', 'viridis');

function Lerp(A, B: Word; T: Double): Word;
begin
  Result := Round(A + (B - A) * T);
end;

function FbColourMap(AMap: Integer; AValue: Double): TFPColor;
const
  { viridis, at five points }
  V: array[0..4, 0..2] of Byte = ((68, 1, 84), (59, 82, 139), (33, 145, 140),
    (94, 201, 98), (253, 231, 37));
var
  T, F: Double;
  i: Integer;
begin
  T := EnsureRange(AValue, 0, 1);
  Result.Alpha := alphaOpaque;
  case AMap of
    1:
    begin
      Result.Red := Round(Min(1, T * 3) * $FFFF);
      Result.Green := Round(EnsureRange(T * 3 - 1, 0, 1) * $FFFF);
      Result.Blue := Round(EnsureRange(T * 3 - 2, 0, 1) * $FFFF);
    end;
    2:
    begin
      Result.Red := Round(EnsureRange(1.5 - Abs(4 * T - 3), 0, 1) * $FFFF);
      Result.Green := Round(EnsureRange(1.5 - Abs(4 * T - 2), 0, 1) * $FFFF);
      Result.Blue := Round(EnsureRange(1.5 - Abs(4 * T - 1), 0, 1) * $FFFF);
    end;
    3:
    begin
      F := T * 4;
      i := Min(3, Trunc(F));
      F := F - i;
      Result.Red := Lerp(V[i, 0] * 257, V[i + 1, 0] * 257, F);
      Result.Green := Lerp(V[i, 1] * 257, V[i + 1, 1] * 257, F);
      Result.Blue := Lerp(V[i, 2] * 257, V[i + 1, 2] * 257, F);
    end;
    else
      Result.Red := Round(T * $FFFF);
      Result.Green := Result.Red;
      Result.Blue := Result.Red;
  end;
end;

constructor TFbArrayPage.CreateFor(AOwner: TPageControl; AHost: IFbHost;
  const ADb, AId, APath, AArrayJson: string);
var
  J: TJSONData;
  S: TJSONData;
  i: Integer;
  L: TLabel;
  Bottom: TPanel;
begin
  inherited CreatePage(AOwner, AHost, 'array:' + ADb + #0 + AId + #0 + APath,
    AId + ' ' + APath);
  FDb := ADb;
  FId := AId;
  FPath := APath;
  FRemote := AHost.ServerInfo.IsFairDB;
  FImage := TBitmap.Create;
  J := nil;
  try
    J := GetJSON(AArrayJson, True);
  except
    J := nil;
  end;
  if J is TJSONObject then FSource := TJSONObject(J) else
  begin
    J.Free;
    FSource := TJSONObject.Create;
  end;
  FType := FSource.Get('_ArrayType_', '');
  S := FSource.Find('_ArraySize_');
  if S is TJSONArray then
  begin
    SetLength(FDims, TJSONArray(S).Count);
    for i := 0 to High(FDims) do FDims[i] := TJSONArray(S)[i].AsInteger;
  end
  else if (S <> nil) and (S.JSONType = jtNumber) then
  begin
    SetLength(FDims, 1);
    FDims[0] := S.AsInteger;
  end;
  SetLength(FIndex, Length(FDims));
  for i := 0 to High(FDims) do FIndex[i] := FDims[i] div 2;

  FAcross := TComboBox.Create(Self);
  AddToBar(FAcross);
  FAcross.Style := csDropDownList;
  FAcross.Width := 190;
  for i := 0 to Min(2, High(FDims)) do FAcross.Items.Add(Format('slices across dimension %d', [i + 1]));
  FAcross.Visible := Length(FDims) >= 3;
  if Length(FDims) >= 3 then FAcross.ItemIndex := 2;
  FAcross.OnChange := @AcrossChange;
  FMap := TComboBox.Create(Self);
  AddToBar(FMap);
  FMap.Style := csDropDownList;
  FMap.Width := 110;
  for i := 0 to High(MapNames) do FMap.Items.Add(MapNames[i]);
  FMap.ItemIndex := 0;
  FMap.OnChange := @MapChange;
  FAuto := TCheckBox.Create(Self);
  AddToBar(FAuto);
  FAuto.Caption := 'range of each slice';
  FAuto.Checked := True;
  FAuto.OnChange := @MapChange;
  AddButton('Save slice...', 'Save what is shown as a JData file (.jdt, JSON)', @SaveClick);

  FSliders := TPanel.Create(Self);
  FSliders.Parent := Self;
  FSliders.Align := alTop;
  FSliders.Top := FBar.Top + FBar.Height + 1;
  FSliders.BevelOuter := bvNone;
  FSliders.Height := 0;

  Bottom := TPanel.Create(Self);
  Bottom.Parent := Self;
  Bottom.Align := alBottom;
  Bottom.Height := 48;
  Bottom.BevelOuter := bvNone;
  FInfo := TLabel.Create(Self);
  FInfo.Parent := Bottom;
  FInfo.SetBounds(8, 4, 900, 20);
  FHover := TLabel.Create(Self);
  FHover.Parent := Bottom;
  FHover.SetBounds(8, 24, 900, 20);
  L := FHover;
  L.Caption := 'Point at the image for the value there';

  FBox := TPaintBox.Create(Self);
  FBox.Parent := Self;
  FBox.Align := alClient;
  FBox.OnPaint := @BoxPaint;
  FBox.OnMouseMove := @BoxMove;
  Layout;
end;

destructor TFbArrayPage.Destroy;
begin
  FImage.Free;
  FSource.Free;
  inherited Destroy;
end;

procedure TFbArrayPage.Layout;
var
  i, n, Y: Integer;
  T: TTrackBar;
  L: TLabel;
  Across: Integer;
begin
  while FSliders.ControlCount > 0 do FSliders.Controls[0].Free;
  n := Length(FDims);
  if n >= 3 then Across := FAcross.ItemIndex else Across := -1;
  { the two dimensions on screen: the first two of the first three not sliced across }
  FShown[0] := -1;
  FShown[1] := -1;
  for i := 0 to Min(2, n - 1) do
    if i <> Across then
      if FShown[0] < 0 then FShown[0] := i
      else if FShown[1] < 0 then FShown[1] := i;
  Y := 4;
  for i := 0 to n - 1 do
  begin
    if (i = FShown[0]) or (i = FShown[1]) or (FDims[i] <= 1) then Continue;
    L := TLabel.Create(Self);
    L.Parent := FSliders;
    L.SetBounds(8, Y + 6, 170, 20);
    L.Caption := Format('dimension %d: %d of %d', [i + 1, FIndex[i] + 1, FDims[i]]);
    L.Tag := i;
    T := TTrackBar.Create(Self);
    T.Parent := FSliders;
    T.SetBounds(180, Y, 520, 30);
    T.Min := 0;
    T.Max := FDims[i] - 1;
    T.Position := FIndex[i];
    T.Tag := i;
    T.OnChange := @SliderChange;
    Inc(Y, 32);
  end;
  FSliders.Height := Y;
end;

procedure TFbArrayPage.Reload;
begin
  if Length(FDims) = 0 then
  begin
    FInfo.Caption := 'This value has no _ArraySize_: not an array FairBird can show';
    Exit;
  end;
  if FRemote then AskSlice else SliceHere;
end;

procedure TFbArrayPage.Shown;
var
  F: TStringList;
  i: Integer;
  S: string;
begin
  F := TStringList.Create;
  try
    S := '';
    for i := 0 to High(FDims) do
    begin
      if i > 0 then S := S + ' x ';
      S := S + IntToStr(FDims[i]);
    end;
    F.Values['Document'] := FId;
    F.Values['Path'] := FPath;
    F.Values['Type'] := FType;
    F.Values['Size'] := S;
    if FRemote then F.Values['Read'] := 'a slice at a time (_region)'
    else F.Values['Read'] := 'decoded from the document';
    FHost.Inspect('N-D array', F);
  finally
    F.Free;
  end;
end;

function TFbArrayPage.RegionSpec: string;
var
  i: Integer;
begin
  Result := '';
  for i := 0 to High(FDims) do
  begin
    if i > 0 then Result := Result + ',';
    if (i = FShown[0]) or (i = FShown[1]) then Result := Result + ':'
    else Result := Result + IntToStr(FIndex[i]);
  end;
end;

procedure TFbArrayPage.AskSlice;
var
  R: TFbRequest;
begin
  { one slice at a time: a slider dragged asks again only once the last answer is in }
  if FAsking then
  begin
    FPending := True;
    Exit;
  end;
  FAsking := True;
  R := TFbRequest.Create;
  R.Method := 'GET';
  R.Path := FbDocPath(FDb, FId) + '/_region/' + FbEncode(FPath) + '?r=' + RegionSpec;
  R.Accept := 'application/octet-stream';
  R.Owner := Self;
  R.OnDone := @GotSlice;
  FHost.Client.Send(R);
end;

procedure TFbArrayPage.GotSlice(R: TFbRequest);
var
  A: TFbArray;
begin
  FAsking := False;
  if not R.Ok or not FbRawArray(R.Header('X-JData-Type'), R.Header('X-JData-Size'),
    R.Response, A) then
  begin
    { not a stored array FairDB can cut (or not FairDB after all): decode it here }
    FRemote := False;
    SliceHere;
    Exit;
  end;
  FSlice := A;
  if FShown[1] >= 0 then
  begin
    FRows := FDims[FShown[0]];
    FCols := FDims[FShown[1]];
  end
  else
  begin
    FRows := 1;
    FCols := FDims[0];
  end;
  Render;
  if FPending then
  begin
    FPending := False;
    AskSlice;
  end;
end;

procedure TFbArrayPage.SliceHere;
var
  Strides: array of Int64;
  i, r, c, n, Es: Integer;
  Base, At: Int64;
begin
  if not FHaveWhole then
  begin
    if not FbDecodeJData(FSource, FWhole) then
    begin
      FInfo.Caption := 'The array''s data cannot be decoded here (its payload is not inline ' +
        'or zlib, or was not sent with the document)';
      Exit;
    end;
    FHaveWhole := True;
  end;
  n := Length(FDims);
  SetLength(Strides, n);
  if n = 0 then Exit;
  Strides[n - 1] := 1;
  for i := n - 2 downto 0 do Strides[i] := Strides[i + 1] * FDims[i + 1];
  Base := 0;
  for i := 0 to n - 1 do
    if (i <> FShown[0]) and (i <> FShown[1]) then Inc(Base, FIndex[i] * Strides[i]);
  if FShown[1] >= 0 then
  begin
    FRows := FDims[FShown[0]];
    FCols := FDims[FShown[1]];
  end
  else
  begin
    FRows := 1;
    FCols := FDims[0];
  end;
  Es := FbElemSize(FWhole.Kind);
  FSlice := Default(TFbArray);
  FSlice.Kind := FWhole.Kind;
  SetLength(FSlice.Dims, 2);
  FSlice.Dims[0] := FRows;
  FSlice.Dims[1] := FCols;
  SetLength(FSlice.Data, Int64(FRows) * FCols * Es);
  for r := 0 to FRows - 1 do
    for c := 0 to FCols - 1 do
    begin
      if FShown[1] >= 0 then
        At := Base + r * Strides[FShown[0]] + c * Strides[FShown[1]]
      else
        At := c;
      if (At + 1) * Es <= Length(FWhole.Data) then
        Move(FWhole.Data[At * Es], FSlice.Data[(Int64(r) * FCols + c) * Es], Es);
    end;
  Render;
end;

procedure TFbArrayPage.Render;
var
  Img: TLazIntfImage;
  r, c: Integer;
  V, Span: Double;
begin
  if FAuto.Checked or (FLow = FHigh) then
    if not FbArrayRange(FSlice, FLow, FHigh) then
    begin
      FLow := 0;
      FHigh := 1;
    end;
  Span := FHigh - FLow;
  if Span = 0 then Span := 1;
  if FRows > 1 then
  begin
    Img := TLazIntfImage.Create(0, 0, [riqfRGB]);
    try
      Img.SetSize(FCols, FRows);
      for r := 0 to FRows - 1 do
        for c := 0 to FCols - 1 do
        begin
          V := FbArrayValue(FSlice, Int64(r) * FCols + c);
          Img.Colors[c, r] := FbColourMap(FMap.ItemIndex, (V - FLow) / Span);
        end;
      FImage.LoadFromIntfImage(Img);
    finally
      Img.Free;
    end;
  end;
  FInfo.Caption := Format('%s, %d x %d shown; values %g to %g', [FType, FRows, FCols, FLow, FHigh]);
  if Length(FDims) > 2 then FInfo.Caption := FInfo.Caption + ' (region ' + RegionSpec + ')';
  FBox.Invalidate;
end;

function TFbArrayPage.ImageRect: TRect;
var
  W, H: Integer;
  S: Double;
begin
  W := FBox.Width - 16;
  H := FBox.Height - 16;
  if (FCols = 0) or (FRows = 0) or (W <= 0) or (H <= 0) then Exit(Rect(0, 0, 0, 0));
  S := Min(W / FCols, H / FRows);
  Result.Left := 8 + (W - Round(FCols * S)) div 2;
  Result.Top := 8 + (H - Round(FRows * S)) div 2;
  Result.Right := Result.Left + Round(FCols * S);
  Result.Bottom := Result.Top + Round(FRows * S);
end;

procedure TFbArrayPage.BoxPaint(Sender: TObject);
var
  C: TCanvas;
  i, X, Y: Integer;
  Ink: TColor;
  V: Double;
begin
  C := FBox.Canvas;
  if FbCurrentTheme = ftSystem then
  begin
    C.Brush.Color := clWindow;
    Ink := clWindowText;
  end
  else
  begin
    C.Brush.Color := FbBlend(FbBase, FbText, 4);
    Ink := FbText;
  end;
  C.FillRect(0, 0, FBox.Width, FBox.Height);
  if FRows > 1 then
  begin
    { nearest neighbour: each value is a block of colour, not a blur }
    C.AntialiasingMode := amOff;
    C.StretchDraw(ImageRect, FImage);
  end
  else if FCols > 0 then
  begin
    { a 1-D array: a line }
    C.Pen.Color := Ink;
    for i := 0 to FCols - 1 do
    begin
      V := FbArrayValue(FSlice, i);
      X := 10 + Round((FBox.Width - 20) * i / Max(1, FCols - 1));
      if FHigh = FLow then Y := FBox.Height div 2
      else Y := FBox.Height - 10 - Round((FBox.Height - 20) * (V - FLow) / (FHigh - FLow));
      if i = 0 then C.MoveTo(X, Y) else C.LineTo(X, Y);
    end;
  end;
end;

procedure TFbArrayPage.BoxMove(Sender: TObject; Shift: TShiftState; X, Y: Integer);
var
  R: TRect;
  Row, Col: Integer;
  Idx: string;
  i: Integer;
begin
  if FRows <= 1 then
  begin
    if FCols = 0 then Exit;
    Col := Round((X - 10) / Max(1, FBox.Width - 20) * (FCols - 1));
    if (Col < 0) or (Col >= FCols) then Exit;
    FHover.Caption := Format('[%d] = %g', [Col + 1, FbArrayValue(FSlice, Col)]);
    Exit;
  end;
  R := ImageRect;
  if (X < R.Left) or (X >= R.Right) or (Y < R.Top) or (Y >= R.Bottom) then Exit;
  Col := (X - R.Left) * FCols div Max(1, R.Right - R.Left);
  Row := (Y - R.Top) * FRows div Max(1, R.Bottom - R.Top);
  { the indices of the value, 1-based, as JData's users count them }
  Idx := '';
  for i := 0 to High(FDims) do
  begin
    if i > 0 then Idx := Idx + ', ';
    if i = FShown[0] then Idx := Idx + IntToStr(Row + 1)
    else if i = FShown[1] then Idx := Idx + IntToStr(Col + 1)
    else Idx := Idx + IntToStr(FIndex[i] + 1);
  end;
  FHover.Caption := Format('(%s) = %g', [Idx, FbArrayValue(FSlice, Int64(Row) * FCols + Col)]);
end;

procedure TFbArrayPage.SliderChange(Sender: TObject);
var
  T: TTrackBar;
  i: Integer;
begin
  T := Sender as TTrackBar;
  FIndex[T.Tag] := T.Position;
  for i := 0 to FSliders.ControlCount - 1 do
    if (FSliders.Controls[i] is TLabel) and (FSliders.Controls[i].Tag = T.Tag) then
      TLabel(FSliders.Controls[i]).Caption := Format('dimension %d: %d of %d',
        [T.Tag + 1, T.Position + 1, FDims[T.Tag]]);
  if FRemote then AskSlice else SliceHere;
end;

procedure TFbArrayPage.AcrossChange(Sender: TObject);
begin
  Layout;
  if FRemote then AskSlice else SliceHere;
end;

procedure TFbArrayPage.ShowSlice(AAcross, AIndex: Integer);
begin
  if Length(FDims) >= 3 then
  begin
    FAcross.ItemIndex := AAcross;
    FIndex[AAcross] := AIndex;
    Layout;
  end;
  if FRemote then AskSlice else SliceHere;
end;

procedure TFbArrayPage.MapChange(Sender: TObject);
begin
  if Length(FSlice.Data) > 0 then Render;
end;

procedure TFbArrayPage.SaveClick(Sender: TObject);
var
  D: TSaveDialog;
  O: TJSONObject;
  A: TJSONArray;
  i: Int64;
  L: TStringList;
begin
  if Length(FSlice.Data) = 0 then Exit;
  D := TSaveDialog.Create(Self);
  L := TStringList.Create;
  O := nil;
  try
    D.Title := 'Save the slice';
    D.Filter := 'JData (*.jdt)|*.jdt|JSON (*.json)|*.json';
    D.DefaultExt := 'jdt';
    D.FileName := 'slice.jdt';
    D.Options := D.Options + [ofOverwritePrompt];
    if not D.Execute then Exit;
    A := TJSONArray.Create;
    for i := 0 to Int64(FRows) * FCols - 1 do A.Add(FbArrayValue(FSlice, i));
    O := TJSONObject.Create(['_ArrayType_', FbArrayKindName(FSlice.Kind),
      '_ArraySize_', TJSONArray.Create([FRows, FCols]), '_ArrayData_', A]);
    L.Text := O.AsJSON;
    L.SaveToFile(D.FileName);
    FHost.Say('Saved ' + D.FileName);
  finally
    O.Free;
    L.Free;
    D.Free;
  end;
end;

end.
