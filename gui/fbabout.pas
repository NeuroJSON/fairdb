{ FairBird - the version, and the About box.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbabout;

{$mode objfpc}{$H+}

interface

uses
  Classes, SysUtils, Forms, Controls, StdCtrls, ExtCtrls, Graphics, LCLIntf;

const
  { Kept in step with FairDB's own version: the two are released together. }
  FbVersion = '0.1.0';
  FbHomePage = 'https://github.com/NeuroJSON/fairdb';

{ The About box: the logo, the version, the licence and the project's page. }
procedure FbShowAbout(AOwner: TComponent);

implementation

uses
  fbicons, fbdpi;

type
  TFbAboutLinks = class
    class procedure OpenHome(Sender: TObject);
  end;

class procedure TFbAboutLinks.OpenHome(Sender: TObject);
begin
  OpenURL(FbHomePage);
end;

procedure FbShowAbout(AOwner: TComponent);
var
  F: TForm;
  Logo: TImage;
  Png: TPortableNetworkGraphic;
  Title, Body, Link: TLabel;
  Ok: TButton;
begin
  F := TForm.CreateNew(AOwner);
  try
    F.Caption := 'About FairBird';
    F.BorderStyle := bsDialog;
    F.Position := poOwnerFormCenter;
    F.ClientWidth := 420;
    F.ClientHeight := 236;

    Logo := TImage.Create(F);
    Logo.Parent := F;
    Logo.SetBounds(20, 20, 96, 96);
    Logo.Stretch := True;
    Logo.Proportional := True;
    Png := FbAppLogo;
    if Png <> nil then
      try
        Logo.Picture.Assign(Png);
      finally
        Png.Free;
      end;

    Title := TLabel.Create(F);
    Title.Parent := F;
    Title.Left := 136;
    Title.Top := 22;
    Title.Caption := 'FairBird ' + FbVersion;
    Title.Font.Style := [fsBold];
    Title.Font.Size := FbScalePointSize(14);

    Body := TLabel.Create(F);
    Body.Parent := F;
    Body.Left := 136;
    Body.Top := 56;
    Body.Width := 264;
    Body.WordWrap := True;
    Body.AutoSize := True;
    Body.Caption :=
      'A desktop client for FairDB and CouchDB: browse and edit databases, ' +
      'documents and attachments, run queries, manage access, replication and ' +
      'a local server.' + LineEnding + LineEnding +
      'Copyright (C) 2026 Qianqian Fang' + LineEnding +
      'Apache License 2.0. Part of the NeuroJSON project (NIH U24-NS124027).';

    Link := TLabel.Create(F);
    Link.Parent := F;
    Link.Left := 136;
    Link.Top := 190;
    Link.Caption := FbHomePage;
    Link.Font.Color := clHighlight;
    Link.Font.Style := [fsUnderline];
    Link.Cursor := crHandPoint;
    Link.OnClick := @TFbAboutLinks.OpenHome;

    Ok := TButton.Create(F);
    Ok.Parent := F;
    Ok.Caption := 'OK';
    Ok.ModalResult := mrOk;
    Ok.Default := True;
    Ok.Cancel := True;
    Ok.SetBounds(20, 186, 96, 30);

    F.ShowModal;
  finally
    F.Free;
  end;
end;

end.
