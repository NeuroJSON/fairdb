{ FairBird - a desktop client for FairDB and CouchDB.

  The order of the calls in the main block matters; each one says why.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
program fairbird;

{$mode objfpc}{$H+}

uses
 {$IFDEF UNIX}
  cthreads,
 {$ENDIF}
  Interfaces, Forms, SysUtils, Graphics,
  fbdpi, fbicons, fbabout, fbmain;

{$R *.res}

{ A headless run has nobody to press OK.  Anything the LCL does not handle itself ends in a
  modal dialog that waits for a click, so a fault in --self-test would hang a CI job instead
  of failing it.  Assigned to Application.OnException, the same fault becomes a line on
  stderr and an exit code. }
type
  TFbHeadless = class
    class procedure Report(Sender: TObject; E: Exception);
  end;

  class procedure TFbHeadless.Report(Sender: TObject; E: Exception);
  begin
    WriteLn(StdErr, E.ClassName, ': ', E.Message);
    Flush(StdErr);
    Halt(2);
  end;

  { The name GetAppConfigDir files the settings under. }
  function FbAppName: string;
  begin
    Result := 'fairbird';
  end;

  procedure Usage;
  begin
    WriteLn('usage: fairbird [options]');
    WriteLn('  --version            print the version and exit');
    WriteLn('  --self-test          build the window, check every pane, icon and theme, and');
    WriteLn('                       exit with the number of failures');
    WriteLn('  --dump-icons [f.png] write a contact sheet of every icon, and exit');
  end;

{ No ghost window at startup.  When the main form's handle is made, the gtk2 backend maps a
  small empty window to measure the window manager's frame, which flashes on screen; it
  skips that when the process was given --disableaccurateframe, which is added here. }
  procedure SkipFrameProbe;
{$IFDEF LINUX}
  const
    Opt: PChar = '--disableaccurateframe';
  var
    NewArgv: PPChar;
    i: Integer;
  begin
    GetMem(NewArgv, (argc + 2) * SizeOf(PChar));
    for i := 0 to argc - 1 do NewArgv[i] := argv[i];
    NewArgv[argc] := Opt;
    NewArgv[argc + 1] := nil;
    argv := NewArgv;
    Inc(argc);
  end;
{$ELSE}
begin
end;
{$ENDIF}

var
  Failures: Integer;
  Sheet: string;
  i: Integer;
  SelfTest: Boolean;

begin
  OnGetApplicationName := @FbAppName;
  RequireDerivedFormResource := False;
  Application.Title := 'FairBird';

  SelfTest := False;
  Sheet := '';
  i := 1;
  while i <= ParamCount do
  begin
    if ParamStr(i) = '--version' then
    begin
      WriteLn('FairBird ', FbVersion);
      Halt(0);
    end
    else if (ParamStr(i) = '--help') or (ParamStr(i) = '-h') then
    begin
      Usage;
      Halt(0);
    end
    else if ParamStr(i) = '--self-test' then SelfTest := True
    else if ParamStr(i) = '--dump-icons' then
    begin
      Sheet := 'icons.png';
      if (i < ParamCount) and (Copy(ParamStr(i + 1), 1, 1) <> '-') then
      begin
        Inc(i);
        Sheet := ParamStr(i);
      end;
    end
    else
    begin
      WriteLn(StdErr, 'fairbird: unknown option ', ParamStr(i), ' (see --help)');
      Halt(2);
    end;
    Inc(i);
  end;

  {$IFDEF LINUX}
  { gtk2 caps Application.Scaled at the Xft DPI and reverts a manual bump on Show, so it
    cannot honour the desktop's integer scaling factor.  LCL scaling stays off and fbdpi
    scales the forms instead. }
  Application.Scaled := False;
  {$ELSE}
  { Windows and macOS report a true per-monitor DPI; LCL is right there. }
  Application.Scaled := True;
  {$ENDIF}

  if (Sheet <> '') or SelfTest then Application.OnException := @TFbHeadless.Report;

  if Sheet <> '' then
  begin
    Application.Initialize;
    if FbSaveIconSheet(Sheet, 32, clBlack) then WriteLn('wrote ', Sheet)
    else
    begin
      WriteLn(StdErr, 'fairbird: could not write ', Sheet);
      Halt(1);
    end;
    Halt(0);
  end;

  if not SelfTest then SkipFrameProbe;
  Application.Initialize;

  { The logo on the window and the task bar entry.  After Initialize, because it needs a
    widget set to hold the bitmap. }
  FbApplyWindowIcon;

  { Before the first widget: a widget is measured as it is built, with the font it had. }
  FbInstallChromeStyle;

  { Before the first form, so every form there will ever be is scaled as it is shown,
    including the message boxes the LCL builds where we cannot reach them. }
  FbInstallFormScaler;

  Application.CreateForm(TFbMain, fmMain);

  { Reaches the forms that already exist; the scaler above handles the rest.  The icons are
    built after, at the size the scaled toolbar asks for. }
  FbApplyAdaptiveScale;
  fmMain.BuildIcons;

  if SelfTest then
  begin
    Failures := fmMain.RunSelfTest;
    WriteLn(Format('%d failure(s)', [Failures]));
    if Failures > 0 then Halt(1);
    Halt(0);
  end;

  Application.Run;
end.
