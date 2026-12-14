{ FairBird - the version, and the options that need no window.

  This unit is named in fairbird.lpr before the LCL's Interfaces, and uses nothing of the
  LCL, so its initialization runs first: on gtk2 the widget set opens the display while
  units are initialized, before the program's own code starts, and without a display
  (a terminal on a server, a package's post-install check, CI) the program would stop
  there.  --version and --help are answered here instead, and need no display.

  Copyright (C) 2026 Qianqian Fang <q.fang at neu.edu>
  Licensed under the Apache License, Version 2.0; see LICENSE in the repository root. }
unit fbcli;

{$mode objfpc}{$H+}

interface

const
  { Kept in step with FairDB's own version: the two are released together. }
  FbVersion = '0.1.0';

procedure FbUsage;

implementation

{$IFDEF WINDOWS}
uses
  Windows;
{$ENDIF}

{ A Windows program built as a GUI application starts with its standard output assigned but
  not opened, and its standard error shown in a message box (the RTL's SysInitStdIO).  For
  the options that print -- and for a self-test, where a message box is a CI job that waits
  for a click until it is killed -- both are opened onto the handles the program was given,
  which under a shell or CI are pipes. }
procedure OpenStdIO;
begin
  {$IFDEF WINDOWS}
  if IsConsole then Exit;
  if GetStdHandle(STD_OUTPUT_HANDLE) <> 0 then
  begin
    Assign(Output, '');
    Rewrite(Output);
    Assign(StdErr, '');
    Rewrite(StdErr);
    if GetStdHandle(STD_ERROR_HANDLE) <> 0 then
      TextRec(StdErr).Handle := THandle(GetStdHandle(STD_ERROR_HANDLE));
  end;
  {$ENDIF}
end;

procedure FbUsage;
begin
  WriteLn('usage: fairbird [options] [server address]');
  WriteLn('  a server address, such as http://127.0.0.1:5984 or');
  WriteLn('  http://user:password@host:5984, is connected to at startup');
  WriteLn('  --db NAME            with a server address: open this database once connected');
  WriteLn('  --doc ID             with --db: and this document in it');
  WriteLn('  --query              with --db: and its Query page');
  WriteLn('  --array PATH         with --doc: and the N-D array at PATH ($.vol)');
  WriteLn('  --local              open the Local server page (a FairDB on this computer)');
  WriteLn('  --version            print the version and exit');
  WriteLn('  --self-test          build the window, check every pane, icon and theme (and,');
  WriteLn('                       with a fairdb program, drive it through a real server);');
  WriteLn('                       exit with the number of failures');
  WriteLn('  --dump-icons [f.png] write a contact sheet of every icon, and exit');
end;

var
  i: Integer;

initialization
  for i := 1 to ParamCount do
    if (ParamStr(i) = '--version') or (ParamStr(i) = '--help') or (ParamStr(i) = '-h') or
      (ParamStr(i) = '--self-test') or (ParamStr(i) = '--dump-icons') then
      OpenStdIO;
  for i := 1 to ParamCount do
    if ParamStr(i) = '--version' then
    begin
      WriteLn('FairBird ', FbVersion);
      Halt(0);
    end
    else if (ParamStr(i) = '--help') or (ParamStr(i) = '-h') then
    begin
      FbUsage;
      Halt(0);
    end;
end.
