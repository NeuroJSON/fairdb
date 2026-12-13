unit fbtheme;

{ FairBird - the colour themes.

  The whole window is already mixed from three roles: a surface, the text on
  it, and one accent that is the only thing that ever means "this one".  A
  theme is therefore three colours and nothing else, and everything that was
  written against clBtnFace / clWindowText / clHighlight is written against
  FbBase / FbText / FbAccent instead.

  "System" is the default and is not a fourth palette -- it returns the
  theme colours themselves, so a desktop that changes its own look is
  followed, which is where the first FairBird's hard-coded greys failed.

  Ported from MCX Studio 2 (mcx/mcxstudio2) by its author.
  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Graphics, Forms;

type
  TFbTheme = (ftSystem, ftLight, ftDark, ftOcean);

const
  FbThemeNames: array[TFbTheme] of string =
    ('Follow the desktop', 'Light', 'Dark', 'Ocean');

{ The three roles.  Every colour in the window comes from these. }
function FbBase: TColor;
function FbText: TColor;
function FbAccent: TColor;

{ Near-white or near-black, whichever can be read on ABack.  Needed wherever
  something sits on the accent rather than on the surface: the accent is a
  fixed colour and the surface is not, so no single text colour works on
  both. }
function FbReadable(ABack: TColor): TColor;

{ A colour APercent of the way from A to B.  Here rather than in the form
  because the view needs it too. }
function FbBlend(A, B: TColor; APercent: Integer): TColor;

function FbCurrentTheme: TFbTheme;
procedure FbSetTheme(ATheme: TFbTheme);

{ The name as it is written in the settings file, and back.  A name rather
  than the ordinal, so inserting a theme does not silently move everyone
  who had picked a later one. }
function FbThemeToStr(ATheme: TFbTheme): string;
function FbStrToTheme(const AName: string): TFbTheme;

{ Remembered between sessions, in a one-line file of its own next to the
  saved pane layout.  Its own file because a layout written by an older build
  is discarded wholesale, and a colour choice should not go with it. }
procedure FbLoadTheme;
procedure FbSaveTheme;

implementation

type
  TFbPalette = record
    Base, Text, Accent: TColor;
  end;

const
  { TColor literals are $00BBGGRR, so these read backwards: $00C86E1E is
    r=1e g=6e b=c8, a mid blue.  Kept as literals because the alternative is
    a constructor call, which a const array cannot have. }
  Palettes: array[TFbTheme] of TFbPalette = (
    { System -- never read; see FbBase. }
    (Base: clBtnFace; Text: clWindowText; Accent: clHighlight),
    (Base: TColor($00F2F1EF); Text: TColor($00262220); Accent: TColor($00C86E1E)),
    (Base: TColor($0034302D); Text: TColor($00EAE6E4); Accent: TColor($00E69646)),
    (Base: TColor($00382A1E); Text: TColor($00EEE2D6); Accent: TColor($00A0A000))
    );

var
  GTheme: TFbTheme = ftSystem;

function FbCurrentTheme: TFbTheme;
begin
  Result := GTheme;
end;

procedure FbSetTheme(ATheme: TFbTheme);
begin
  GTheme := ATheme;
end;

function FbBase: TColor;
begin
  if GTheme = ftSystem then Result := ColorToRGB(clBtnFace)
  else Result := Palettes[GTheme].Base;
end;

function FbText: TColor;
begin
  if GTheme = ftSystem then Result := ColorToRGB(clWindowText)
  else Result := Palettes[GTheme].Text;
end;

function FbAccent: TColor;
begin
  if GTheme = ftSystem then Result := ColorToRGB(clHighlight)
  else Result := Palettes[GTheme].Accent;
end;

function FbReadable(ABack: TColor): TColor;
var
  r, g, b: Byte;
begin
  RedGreenBlue(ColorToRGB(ABack), r, g, b);
  { Rec. 601 luma, which is close enough for a two-way decision. }
  if (r * 299 + g * 587 + b * 114) div 1000 > 140 then
    Result := TColor($00201C1A)
  else
    Result := TColor($00F4F2F0);
end;

function FbBlend(A, B: TColor; APercent: Integer): TColor;
var
  ra, ga, ba, rb, gb, bb: Byte;
begin
  RedGreenBlue(ColorToRGB(A), ra, ga, ba);
  RedGreenBlue(ColorToRGB(B), rb, gb, bb);
  Result := RGBToColor(
    ra + (Integer(rb) - ra) * APercent div 100,
    ga + (Integer(gb) - ga) * APercent div 100,
    ba + (Integer(bb) - ba) * APercent div 100);
end;

function FbThemeToStr(ATheme: TFbTheme): string;
const
  Keys: array[TFbTheme] of string = ('system', 'light', 'dark', 'ocean');
begin
  Result := Keys[ATheme];
end;

function FbStrToTheme(const AName: string): TFbTheme;
var
  T: TFbTheme;
begin
  for T := Low(TFbTheme) to High(TFbTheme) do
    if SameText(FbThemeToStr(T), AName) then Exit(T);
  Result := ftSystem;
end;

function FbThemeFile: string;
begin
  Result := IncludeTrailingPathDelimiter(GetAppConfigDir(False)) + 'theme';
end;

procedure FbLoadTheme;
var
  F: TStringList;
begin
  if not FileExists(FbThemeFile) then Exit;
  F := TStringList.Create;
  try
    try
      F.LoadFromFile(FbThemeFile);
      if F.Count > 0 then GTheme := FbStrToTheme(Trim(F[0]));
    except
      { An unreadable preference is the default preference. }
    end;
  finally
    F.Free;
  end;
end;

procedure FbSaveTheme;
var
  F: TStringList;
begin
  F := TStringList.Create;
  try
    try
      ForceDirectories(ExtractFilePath(FbThemeFile));
      F.Add(FbThemeToStr(GTheme));
      F.SaveToFile(FbThemeFile);
    except
      { Not worth refusing to close over. }
    end;
  finally
    F.Free;
  end;
end;

end.
