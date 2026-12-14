{ FairBird - the Connect dialog.

  A saved connection to pick, or a new one: the server's address, the user to sign in as and
  the password.  The password is saved only when "Remember the password" is ticked.  The
  connection is saved under a name made from its address.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbconnect;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Forms, Controls, StdCtrls, ExtCtrls, Dialogs, fbconn;

{ Shows the dialog.  True with AProfile filled when the user chose to connect; the profile is
  then also saved in AProfiles (and AProfiles.Last set to it). }
function FbAskConnection(AOwner: TComponent; AProfiles: TFbProfiles;
  out AProfile: TFbProfile): Boolean;

{ Asks for the user name and password to sign in to AServer with.  True when the user chose
  to sign in; AUser and APassword hold what was typed, and ARemember whether the password is
  to be saved with the connection. }
function FbAskSignIn(AOwner: TComponent; const AServer: string; var AUser, APassword: string;
  var ARemember: Boolean): Boolean;

implementation

type
  TFbConnectForm = class(TForm)
  public
    Saved: TComboBox;
    Address, User, Password: TEdit;
    Remember: TCheckBox;
    Forget: TButton;
    Profiles: TFbProfiles;
    procedure SavedChange(Sender: TObject);
    procedure ForgetClick(Sender: TObject);
    procedure FillSaved;
    procedure Pick(const AName: string);
  end;

procedure TFbConnectForm.FillSaved;
var
  i: Integer;
begin
  Saved.Items.Clear;
  Saved.Items.Add('(a new connection)');
  for i := 0 to Profiles.Count - 1 do Saved.Items.Add(Profiles[i].Name);
end;

procedure TFbConnectForm.Pick(const AName: string);
var
  i: Integer;
begin
  i := Profiles.IndexOf(AName);
  if i < 0 then
  begin
    Saved.ItemIndex := 0;
    Forget.Enabled := False;
    Exit;
  end;
  Saved.ItemIndex := i + 1;
  Address.Text := Profiles[i].URL;
  User.Text := Profiles[i].User;
  Password.Text := Profiles[i].Password;
  Remember.Checked := Profiles[i].Remember;
  Forget.Enabled := True;
end;

procedure TFbConnectForm.SavedChange(Sender: TObject);
begin
  if Saved.ItemIndex <= 0 then
  begin
    Address.Text := 'http://127.0.0.1:5984';
    User.Text := '';
    Password.Text := '';
    Remember.Checked := False;
    Forget.Enabled := False;
  end
  else
    Pick(Saved.Items[Saved.ItemIndex]);
end;

procedure TFbConnectForm.ForgetClick(Sender: TObject);
begin
  if Saved.ItemIndex <= 0 then Exit;
  Profiles.Delete(Saved.Items[Saved.ItemIndex]);
  try
    Profiles.Save;
  except
    on E: Exception do
      MessageDlg('Connect', 'Could not save the connections: ' + E.Message, mtError, [mbOK], 0);
  end;
  FillSaved;
  Saved.ItemIndex := 0;
  SavedChange(nil);
end;

function FbAskConnection(AOwner: TComponent; AProfiles: TFbProfiles;
  out AProfile: TFbProfile): Boolean;
var
  F: TFbConnectForm;
  Y: Integer;

  function Field(const ACaption: string): TEdit;
  var
    L: TLabel;
  begin
    L := TLabel.Create(F);
    L.Parent := F;
    L.Caption := ACaption;
    L.Left := 16;
    L.Top := Y + 4;
    Result := TEdit.Create(F);
    Result.Parent := F;
    Result.Left := 130;
    Result.Top := Y;
    Result.Width := 320;
    Inc(Y, 36);
  end;

var
  L: TLabel;
  Ok, Cancel: TButton;
  URL: string;
begin
  AProfile := Default(TFbProfile);
  F := TFbConnectForm.CreateNew(AOwner);
  try
    F.Profiles := AProfiles;
    F.Caption := 'Connect to a server';
    F.BorderStyle := bsDialog;
    F.Position := poOwnerFormCenter;
    F.ClientWidth := 470;

    Y := 16;
    L := TLabel.Create(F);
    L.Parent := F;
    L.Caption := 'Saved';
    L.Left := 16;
    L.Top := Y + 4;
    F.Saved := TComboBox.Create(F);
    F.Saved.Parent := F;
    F.Saved.Style := csDropDownList;
    F.Saved.Left := 130;
    F.Saved.Top := Y;
    F.Saved.Width := 230;
    F.Saved.OnChange := @F.SavedChange;
    F.Forget := TButton.Create(F);
    F.Forget.Parent := F;
    F.Forget.Caption := 'Forget';
    F.Forget.Hint := 'Remove this saved connection';
    F.Forget.ShowHint := True;
    F.Forget.SetBounds(370, Y, 80, 28);
    F.Forget.OnClick := @F.ForgetClick;
    Inc(Y, 44);

    F.Address := Field('Address');
    F.Address.TextHint := 'http://127.0.0.1:5984';
    F.User := Field('User');
    F.User.TextHint := 'empty: sign in as nobody';
    F.Password := Field('Password');
    F.Password.EchoMode := emPassword;
    F.Password.PasswordChar := '*';

    F.Remember := TCheckBox.Create(F);
    F.Remember.Parent := F;
    F.Remember.Caption := 'Remember the password on this computer';
    F.Remember.Left := 130;
    F.Remember.Top := Y;
    Inc(Y, 44);

    Ok := TButton.Create(F);
    Ok.Parent := F;
    Ok.Caption := 'Connect';
    Ok.Default := True;
    Ok.ModalResult := mrOk;
    Ok.SetBounds(260, Y, 90, 30);
    Cancel := TButton.Create(F);
    Cancel.Parent := F;
    Cancel.Caption := 'Cancel';
    Cancel.Cancel := True;
    Cancel.ModalResult := mrCancel;
    Cancel.SetBounds(360, Y, 90, 30);
    F.ClientHeight := Y + 46;

    F.FillSaved;
    F.SavedChange(nil);
    if AProfiles.Last <> '' then F.Pick(AProfiles.Last);

    repeat
      if F.ShowModal <> mrOk then Exit(False);
      URL := FbNormalizeURL(F.Address.Text);
      if URL <> '' then Break;
      MessageDlg('Connect', 'Type the server''s address, such as http://127.0.0.1:5984.',
        mtWarning, [mbOK], 0);
    until False;

    AProfile.URL := URL;
    AProfile.User := Trim(F.User.Text);
    AProfile.Password := F.Password.Text;
    AProfile.Remember := F.Remember.Checked;
    if F.Saved.ItemIndex > 0 then AProfile.Name := F.Saved.Items[F.Saved.ItemIndex]
    else AProfile.Name := FbProfileNameFor(URL);
    AProfiles.Put(AProfile);
    AProfiles.Last := AProfile.Name;
    try
      AProfiles.Save;
    except
      { not being able to save is no reason not to connect }
    end;
    Result := True;
  finally
    F.Free;
  end;
end;

function FbAskSignIn(AOwner: TComponent; const AServer: string; var AUser, APassword: string;
  var ARemember: Boolean): Boolean;
var
  F: TForm;
  Y: Integer;
  Note, L: TLabel;
  User, Password: TEdit;
  Remember: TCheckBox;
  Ok, Cancel: TButton;

  function Field(const ACaption: string): TEdit;
  begin
    L := TLabel.Create(F);
    L.Parent := F;
    L.Caption := ACaption;
    L.Left := 16;
    L.Top := Y + 4;
    Result := TEdit.Create(F);
    Result.Parent := F;
    Result.Left := 130;
    Result.Top := Y;
    Result.Width := 320;
    Inc(Y, 36);
  end;

begin
  Result := False;
  F := TForm.CreateNew(AOwner);
  try
    F.Caption := 'Sign in';
    F.BorderStyle := bsDialog;
    F.Position := poOwnerFormCenter;
    F.ClientWidth := 470;
    Y := 16;
    Note := TLabel.Create(F);
    Note.Parent := F;
    Note.Caption := 'Sign in to ' + AServer + ' as one of its users or admins.';
    Note.Left := 16;
    Note.Top := Y;
    Inc(Y, 34);
    User := Field('User');
    User.Text := AUser;
    Password := Field('Password');
    Password.EchoMode := emPassword;
    Password.PasswordChar := '*';
    Password.Text := APassword;
    Remember := TCheckBox.Create(F);
    Remember.Parent := F;
    Remember.Caption := 'Remember the password on this computer';
    Remember.Left := 130;
    Remember.Top := Y;
    Remember.Checked := ARemember;
    Inc(Y, 44);
    Ok := TButton.Create(F);
    Ok.Parent := F;
    Ok.Caption := 'Sign in';
    Ok.Default := True;
    Ok.ModalResult := mrOk;
    Ok.SetBounds(260, Y, 90, 30);
    Cancel := TButton.Create(F);
    Cancel.Parent := F;
    Cancel.Caption := 'Cancel';
    Cancel.Cancel := True;
    Cancel.ModalResult := mrCancel;
    Cancel.SetBounds(360, Y, 90, 30);
    F.ClientHeight := Y + 46;
    if AUser = '' then F.ActiveControl := User
    else F.ActiveControl := Password;
    if F.ShowModal <> mrOk then Exit;
    if Trim(User.Text) = '' then Exit;
    AUser := Trim(User.Text);
    APassword := Password.Text;
    ARemember := Remember.Checked;
    Result := True;
  finally
    F.Free;
  end;
end;

end.
