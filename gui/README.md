# FairBird

A desktop client for FairDB and CouchDB, written with Lazarus (Free Pascal): browse and
edit databases, documents, attachments and N-D arrays, run queries, manage access, users
and replication, and start a FairDB server on your own computer. One native program per
platform: gtk2 on Linux, Cocoa on macOS, Win32 on Windows.

What it does:

- **Connect** to any FairDB or CouchDB server (File > Connect, Ctrl+L): saved connections,
  with the password kept only when you ask; or give the address when starting it:
  `fairbird http://user:password@host:5984 [--db NAME [--doc ID [--array PATH] | --query]]`.
- **Sign in** (File > Sign in, or click "not signed in" in the status bar) to browse
  anonymously first and sign in later, or to change user; File > Sign out goes back to
  anonymous. A server that lists its databases only to admins (CouchDB's default, and
  neurojson.io's) gets a notice on the Databases page with a Sign in button and a box to
  open a database by its name.
- **A local server** (File > Local server, the toolbar's start and stop buttons, or
  `fairbird --local`): runs the `fairdb` found next to FairBird or on PATH, on a data folder
  of your choosing, on this computer only. The first start of a new data folder makes its
  admin (saved, hashed, in the folder's `local.ini`); later starts sign in as that admin.
  The window connects to it once it runs, and its output is shown as it comes. A server
  already answering on the port is offered for connecting instead. It stops when FairBird
  quits.
- **The navigator** lists the server's databases, with a filter box.
- **The Databases page**: every database with its documents, deleted documents and sizes;
  create one, or delete one (you type its name to confirm).
- **A database's page**: its documents 100 at a time, with an id-prefix filter (`sub-01/`).
- **A document's page**: edit the JSON (indented, coloured) and Save as a new revision
  (Ctrl+S), with a warning if the server's copy changed meanwhile; Revert, Clone (with its
  attachments), Delete; a tree view; **revisions** (show one, compare it line by line with
  the editor, restore it); **conflicts** (pick the revision to keep, the others go);
  **attachments** (upload, or drop files on the window; download; preview images and text;
  delete). New document: Ctrl+N.
- **Queries** (Ctrl+F, or a database's Query button): Mango `_find` with Explain (which
  index answers, and a warning when none does) and an Indexes dialog to make and delete
  them; a view, with its query parameters; FairDB's full-text `_search` of a view; FairDB's
  `_aggregate` pipelines. Results as a table (the documents' keys as columns) and as JSON;
  Next page follows Mango's bookmark; Export saves CSV or JSON; a double click opens the
  row's document.
- **Design documents**: views listed and edited (map, and a reduce: none, a built-in one,
  or a function), the validation function, Save, and Run to open a view in the Query page.
- **N-D arrays**: a JData array in a document shows in its Tree tab as what it is (type and
  shape); a double click opens it. A 2-D array is an image, one of three or more dimensions
  a slice at a time (across the dimension chosen, a slider for each other one), a 1-D array
  a line; colour maps (gray, hot, jet, viridis), the value under the pointer, and the slice
  saved as JData. On FairDB each slice is read with `_region`, so a large volume shows its
  first slice at once; elsewhere the array is decoded from the document. `_DataLink_` URLs
  open on a double click.
- **Managing a database** (its Manage button): FairDB's access levels (public, readers,
  members, admin only, open) with readers and writers by name and role, and who sees the
  usage counts (CouchDB's `_security` is shown); its changes, followed live (a longpoll
  feed) or since a time; usage counts with a daily chart and the most read documents; the
  largest documents; compaction and view cleanup.
- **Managing the server** (in the navigator): Replication (what the scheduler runs, and a
  form to start one, continuous or not, with a selector), Active tasks (refreshed while
  shown), Users (add, change a password or roles, delete), Configuration (every setting;
  change, add, delete).
- **Folders** (FairDB): a database opened in the navigator lists its folders with their
  document counts; a folder opens as a page of its documents, and can be moved or deleted.
  Documents can be selected and deleted together.
- **The inspector** shows facts about what is selected; **the activity pane** lists every
  request the window makes, and copies any of them as a curl command (right-click).
- Themes (follow the desktop, light, dark, ocean) and HiDPI scaling.

- **Preferences** (View > Preferences): documents per page, and connecting again at startup
  to the last server; **Help > Keyboard shortcuts** lists them all.

Every request runs on a worker thread, so the window never waits on the network.
`https://` servers are reached with OpenSSL where it can be loaded, and otherwise through
the system's `curl` (Windows 10 and later, macOS and most Linux systems have it), which
uses the system's own TLS; the password goes to curl in a private file, never on its
command line.

## Packages

Releases carry FairBird in the macOS `.pkg` (`/Applications/FairBird.app`) and the Windows
installer (a component beside the server), and as Linux packages of its own, which need GTK 2
and run on Ubuntu 18.04, Debian 10, RHEL/Rocky 8 or later (the release builds them in Rocky
Linux 8 with `packaging/linux/build-el8.sh`, so they need no newer glibc):
`gui/packaging/linux/build.sh bin/fairbird OUT` makes the `.deb`, `.rpm` and `.tar.gz`;
`make app` makes `bin/FairBird.app` on a Mac (arm64 and x86_64 joined).

## Building

Needs Lazarus 2.2 or newer and FPC 3.2. On Debian or Ubuntu:

    sudo apt-get install lazarus
    make            # bin/fairbird
    make test       # headless unit tests, then the window's self-test (needs a display,
                    # or: xvfb-run -a make test); both start a real fairdb when they find
                    # one (FAIRDB_BIN, or ../target/debug/fairdb from cargo build)
    make pretty     # format the Pascal sources (JEDI Code Format, tools/pretty-pascal.cfg)

`make` uses a project-local Lazarus configuration (`.lazpcp`), so it neither touches nor
needs your own IDE settings. From the repository root, `make gui` does the same.

## Layout

| file | what it is |
|---|---|
| `fairbird.lpr`, `fairbird.lpi` | the program and its Lazarus project |
| `fbmain.pas` | the main window: navigator, tabs, inspector, activity pane |
| `fbpage.pas`, `fbdbspage.pas`, `fbdbpage.pas`, `fbdocpage.pas` | the pages: databases, a database, a document |
| `fbquerypage.pas`, `fbdesignpage.pas` | the Query page (and its Indexes dialog); a design document's page |
| `fbadminpages.pas` | a database's Manage page; Replication, Active tasks, Users, Configuration |
| `fbarraypage.pas`, `fbjd.pas` | the N-D array viewer; JData decoding (no LCL) |
| `fbconnect.pas` | the Connect and Sign in dialogs |
| `fbserverpage.pas` | the Local server page |
| `fbcli.pas` | the version, and the options answered before any window (`--version`, `--help`) |
| `fbclient.pas` | requests on worker threads, handed back on the UI thread (no LCL) |
| `fbapi.pas` | the server's API: paths, encodings, parsed answers (no LCL) |
| `fbconn.pas` | saved connections, in `connections.ini` (no LCL) |
| `fbserver.pas` | runs a `fairdb` on this computer; its settings (no LCL) |
| `fbprefs.pas` | preferences, and the list of keyboard shortcuts |
| `fbabout.pas` | the About box |
| `fbicons.pas` | the icons: PNG artwork embedded in `fairbird.res`, resampled to the screen |
| `fbtheme.pas`, `fbdpi.pas` | colour themes; HiDPI scaling and gtk2 styling |
| `fbflat.pas` | the flat look: bar buttons, splitters, no bevels or sunken borders |
| `fbjsonsyn.pas` | JSON syntax colouring for the document editor |
| `icons/`, `packaging/icons.map` | the artwork and where each picture came from |
| `tools/pretty-pascal.cfg` | the formatter's settings |

The icons are led's action artwork and mima's larger set in the same style; the logo is
`icons/fairbird.svg`. `make icons` re-copies them and regenerates the resource.

Copyright (C) 2026 Qianqian Fang. Apache License 2.0, like FairDB.
