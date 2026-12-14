{ FairBird - preferences, and the list of keyboard shortcuts.

  Kept in settings.ini ([fairbird]) beside the saved connections: how many documents a
  database's page lists at a time, and whether the window connects again at startup to the
  server it was connected to last (only when that needs no password, or the password is
  remembered).  The theme has its own file (fbtheme), as it is read before any window.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbprefs;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Forms, Controls, StdCtrls, Spin, ExtCtrls, IniFiles;

type
  TFbPrefs = record
    PageSize: Integer;       // documents per page, 10 to 1000
    Reconnect: Boolean;
  end;

var
  { The preferences in force (loaded at startup). }
  FbPreferences: TFbPrefs;

procedure FbLoadPrefs(const AFile: string = '');
procedure FbSavePrefs(const AFile: string = '');

{ The Preferences dialog; True when changed and saved. }
function FbEditPrefs(AOwner: TComponent): Boolean;

{ The keyboard shortcuts, one per line: 'Ctrl+S'#9'Save the document'. }
function FbShortcutList: string;
procedure FbShowShortcuts(AOwner: TComponent);

implementation

uses
  fbserver;

function FileOf(const AFile: string): string;
begin
  if AFile = '' then Result := FbSettingsFile else Result := AFile;
end;

procedure FbLoadPrefs(const AFile: string);
var
  Ini: TIniFile;
begin
  FbPreferences.PageSize := 100;
  FbPreferences.Reconnect := False;
  if not FileExists(FileOf(AFile)) then Exit;
  Ini := nil;
  try
    try
      Ini := TIniFile.Create(FileOf(AFile));
      FbPreferences.PageSize := Ini.ReadInteger('fairbird', 'page_size', 100);
      FbPreferences.Reconnect := Ini.ReadBool('fairbird', 'reconnect', False);
    except
      { unreadable: the defaults }
    end;
  finally
    Ini.Free;
  end;
  if FbPreferences.PageSize < 10 then FbPreferences.PageSize := 10;
  if FbPreferences.PageSize > 1000 then FbPreferences.PageSize := 1000;
end;

procedure FbSavePrefs(const AFile: string);
var
  Ini: TIniFile;
begin
  ForceDirectories(ExtractFilePath(FileOf(AFile)));
  Ini := TIniFile.Create(FileOf(AFile));
  try
    Ini.WriteInteger('fairbird', 'page_size', FbPreferences.PageSize);
    Ini.WriteBool('fairbird', 'reconnect', FbPreferences.Reconnect);
    Ini.UpdateFile;
  finally
    Ini.Free;
  end;
end;

function FbEditPrefs(AOwner: TComponent): Boolean;
var
  F: TForm;
  L: TLabel;
  Size: TSpinEdit;
  Again: TCheckBox;
  Ok, Cancel: TButton;
begin
  Result := False;
  F := TForm.CreateNew(AOwner);
  try
    F.Caption := 'Preferences';
    F.BorderStyle := bsDialog;
    F.Position := poOwnerFormCenter;
    F.ClientWidth := 440;
    F.ClientHeight := 150;
    L := TLabel.Create(F);
    L.Parent := F;
    L.Caption := 'Documents per page';
    L.SetBounds(16, 20, 180, 20);
    Size := TSpinEdit.Create(F);
    Size.Parent := F;
    Size.SetBounds(200, 16, 100, 28);
    Size.MinValue := 10;
    Size.MaxValue := 1000;
    Size.Increment := 50;
    Size.Value := FbPreferences.PageSize;
    Again := TCheckBox.Create(F);
    Again.Parent := F;
    Again.Caption := 'Connect again at startup to the last server';
    Again.SetBounds(16, 58, 400, 24);
    Again.Checked := FbPreferences.Reconnect;
    Ok := TButton.Create(F);
    Ok.Parent := F;
    Ok.Caption := 'OK';
    Ok.Default := True;
    Ok.ModalResult := mrOk;
    Ok.SetBounds(230, 104, 96, 30);
    Cancel := TButton.Create(F);
    Cancel.Parent := F;
    Cancel.Caption := 'Cancel';
    Cancel.Cancel := True;
    Cancel.ModalResult := mrCancel;
    Cancel.SetBounds(332, 104, 96, 30);
    if F.ShowModal <> mrOk then Exit;
    FbPreferences.PageSize := Size.Value;
    FbPreferences.Reconnect := Again.Checked;
    try
      FbSavePrefs;
    except
    end;
    Result := True;
  finally
    F.Free;
  end;
end;

function FbShortcutList: string;
begin
  Result :=
    'Ctrl+L'#9'Connect to a server' + LineEnding +
    'Ctrl+N'#9'New document in the database open' + LineEnding +
    'Ctrl+S'#9'Save the document' + LineEnding +
    'Ctrl+F'#9'Query the database open' + LineEnding +
    'Ctrl+W'#9'Close the tab' + LineEnding +
    'F5'#9'Refresh what is shown' + LineEnding +
    'F9, Ctrl+Enter'#9'Run the query (in a query)' + LineEnding +
    'Enter'#9'Open the selected database, document or row' + LineEnding +
    'Delete'#9'Delete the selection (it asks first)' + LineEnding +
    'F1'#9'FairDB documentation' + LineEnding +
    'Ctrl+Q'#9'Quit';
end;

procedure FbShowShortcuts(AOwner: TComponent);
var
  F: TForm;
  M: TMemo;
  Ok: TButton;
begin
  F := TForm.CreateNew(AOwner);
  try
    F.Caption := 'Keyboard shortcuts';
    F.BorderStyle := bsDialog;
    F.Position := poOwnerFormCenter;
    F.ClientWidth := 460;
    F.ClientHeight := 300;
    M := TMemo.Create(F);
    M.Parent := F;
    M.SetBounds(12, 12, 436, 236);
    M.ReadOnly := True;
    M.Text := FbShortcutList;
    Ok := TButton.Create(F);
    Ok.Parent := F;
    Ok.Caption := 'OK';
    Ok.ModalResult := mrOk;
    Ok.Default := True;
    Ok.Cancel := True;
    Ok.SetBounds(352, 258, 96, 30);
    F.ShowModal;
  finally
    F.Free;
  end;
end;

end.
