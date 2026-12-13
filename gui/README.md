# FairBird

A desktop client for FairDB and CouchDB, written with Lazarus (Free Pascal): browse and
edit databases, documents, attachments and N-D arrays, run queries, manage access, users
and replication, and start a FairDB server on your own computer. One native program per
platform: gtk2 on Linux, Cocoa on macOS, Win32 on Windows.

It is being built in phases. This first one is the window itself: the navigator, tabs,
inspector and activity pane, the toolbar and menus, themes (follow the desktop, light, dark,
ocean) and HiDPI scaling. Connecting to a server comes next.

## Building

Needs Lazarus 2.2 or newer and FPC 3.2. On Debian or Ubuntu:

    sudo apt-get install lazarus
    make            # bin/fairbird
    make test       # headless unit tests, then the window's self-test (needs a display,
                    # or: xvfb-run -a make test)
    make pretty     # format the Pascal sources (JEDI Code Format, tools/pretty-pascal.cfg)

`make` uses a project-local Lazarus configuration (`.lazpcp`), so it neither touches nor
needs your own IDE settings. From the repository root, `make gui` does the same.

## Layout

| file | what it is |
|---|---|
| `fairbird.lpr`, `fairbird.lpi` | the program and its Lazarus project |
| `fbmain.pas` | the main window |
| `fbabout.pas` | the version and the About box |
| `fbicons.pas` | the icons: PNG artwork embedded in `fairbird.res`, resampled to the screen |
| `fbtheme.pas`, `fbdpi.pas` | colour themes; HiDPI scaling and gtk2 styling |
| `fbjsonsyn.pas` | JSON syntax colouring for the document editor |
| `icons/`, `packaging/icons.map` | the artwork and where each picture came from |
| `tools/pretty-pascal.cfg` | the formatter's settings |

The icons are led's action artwork and mima's larger set in the same style; the logo is
`icons/fairbird.svg`. `make icons` re-copies them and regenerates the resource.

Copyright (C) 2026 Qianqian Fang. Apache License 2.0, like FairDB.
