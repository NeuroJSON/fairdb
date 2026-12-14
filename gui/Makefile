# FairBird - a native client for FairDB (and CouchDB), built with Lazarus.
#
#     make            bin/fairbird (Release)
#     make debug      debug/fairbird (range and overflow checks, heaptrc)
#     make test       the headless unit tests, then the window's self-test
#     make icons      re-copy the artwork named in packaging/icons.map, regenerate the .res
#
# lazbuild wants to compile the Lazarus packages we depend on into their own install
# directories, which under a distro package live in /usr and are not writable.  A
# project-local primary config path (.lazpcp) redirects that output here instead, so a
# plain "make" works for an ordinary user and in CI without touching the system Lazarus
# or the developer's own IDE config.  (The same Makefile shape as MCX Studio 2's.)

PROJECT   ?= fairbird
BINARY    ?= fairbird
# the native widget set on Windows and macOS; gtk2 elsewhere
ifeq ($(OS),Windows_NT)
WIDGETSET ?= win32
EXE       := .exe
else ifeq ($(shell uname -s),Darwin)
WIDGETSET ?= cocoa
else
WIDGETSET ?= gtk2
endif
PCP       ?= .lazpcp
LAZBUILD  ?= lazbuild

# Where lazbuild's own LCL lives.
#
# lazbuild normally reads this out of the config its distribution ships.  A
# machine without that file -- a partial install, a Lazarus that has never
# been run, a CI image -- gets "invalid Lazarus directory: " and stops, the
# empty string being what it had to go on.  Naming the directory here is what
# an IDE would have written into the config.
#
# Found by looking for the lcl directory inside a candidate rather than for
# the candidate itself.  /usr/share/lazarus is a real path on a machine that
# keeps its versions underneath it -- /usr/share/lazarus/4.2.0 -- and naming
# that parent produces the very error this is here to avoid.
#
# The install $(LAZBUILD) itself lives in is tried first, so the LCL always
# matches the tool that is about to use it.  That is also how a machine with
# several Lazarus versions picks between them:
#
#     make LAZBUILD=/usr/lib/lazarus/2.2.0/lazbuild
#
# and how any layout this does not know about is handled, since lazbuild is
# on PATH wherever it was installed.  Failing that, the newest of whatever is
# in the usual places, by version rather than by name so that 10.0 sorts above
# 2.2.  Failing that too, nothing is passed and lazbuild is left to its own
# config, which is what it had before any of this.
#
# Either half can be overridden:  make LAZDIR=/opt/lazarus
LAZROOTS ?= /usr/lib/lazarus /usr/lib/lazarus/* \
            /usr/lib64/lazarus /usr/lib64/lazarus/* \
            /usr/share/lazarus /usr/share/lazarus/* \
            /usr/local/share/lazarus /usr/local/share/lazarus/* \
            /usr/local/lib/lazarus /usr/local/lib/lazarus/* \
            /opt/lazarus /opt/lazarus/* /opt/lazarus-* \
            $(HOME)/lazarus $(HOME)/fpcupdeluxe/lazarus \
            /Applications/Lazarus /c/lazarus C:/lazarus

# A case statement would read better than the test below, but make ends a
# $(shell ...) at the first unmatched ')' and "in /*)" is one; ${l#/} would do,
# but make before 4.3 (CentOS 7 has 3.82) reads the '#' as a comment -- so the
# first character is cut out and compared.

# -V is what puts 10.0 above 2.2; it is not in every sort, so ask once.
LAZSORT := $(shell printf 'a\n' | sort -V >/dev/null 2>&1 \
                   && echo 'sort -Vr' || echo 'sort -r')

ifeq ($(origin LAZDIR),undefined)
LAZDIR := $(shell \
    p=$$(command -v $(LAZBUILD) 2>/dev/null); n=0; \
    while [ -n "$$p" ] && [ -L "$$p" ] && [ $$n -lt 20 ]; do \
        n=$$((n + 1)); \
        l=$$(readlink "$$p"); \
        if [ "$$(printf '%s' "$$l" | cut -c1)" = / ]; then p=$$l; \
        else p=$$(dirname "$$p")/$$l; fi; \
    done; \
    if [ -n "$$p" ]; then \
        p=$$(cd "$$(dirname "$$p")" 2>/dev/null && pwd -P); \
    fi; \
    for d in "$$LAZARUSDIR" "$$p" \
             $$(ls -d $(LAZROOTS) 2>/dev/null | $(LAZSORT)); do \
        if [ -n "$$d" ] && [ -d "$$d/lcl" ]; then printf '%s' "$$d"; exit 0; fi; \
    done)
endif

# lazbuild on Windows is a native program: an MSYS path such as /c/lazarus,
# which is what the search above finds there, reads to it as D:\c\lazarus
NATIVEPATH = $(if $(filter Windows_NT,$(OS)),$(shell cygpath -m '$(1)' 2>/dev/null || echo '$(1)'),$(1))

# CPU builds for another processor than the host's, e.g. CPU=x86_64 on an arm64
# Mac (fpc's macOS installer carries the compilers and units of both)
LAZFLAGS = --pcp=$(PCP) --ws=$(WIDGETSET) $(if $(CPU),--cpu=$(CPU)) \
           $(if $(LAZDIR),--lazarusdir=$(call NATIVEPATH,$(LAZDIR)))

.PHONY: all app debug forms icons res pretty sheet test test-unit test-self clean distclean install uninstall

all: forms
	$(LAZBUILD) $(LAZFLAGS) --build-mode=Release $(PROJECT).lpi

debug: forms
	$(LAZBUILD) $(LAZFLAGS) --build-mode=Debug $(PROJECT).lpi

# macOS: bin/FairBird.app, one universal binary (arm64 and x86_64, each built on its own
# and joined with lipo) in a bundle with its icon, an Info.plist whose version is FbVersion's,
# and an ad-hoc signature -- arm64 runs nothing unsigned.  The universal binary is also left
# at bin/fairbird, which the tests run.  (MCX Studio 2's make app.)
APP        ?= bin/FairBird.app
MACCPUS    ?= aarch64 x86_64
APPVERSION ?= $(shell sed -n "s/.*FbVersion = '\([0-9.]*\).*/\1/p" fbcli.pas)

app:
	@for c in $(MACCPUS); do \
	    $(MAKE) all CPU=$$c && mv -f bin/$(BINARY) bin/$(BINARY)-$$c || exit 1; \
	done
	$(RM) -r $(APP) bin/$(BINARY).app
	mkdir -p $(APP)/Contents/MacOS $(APP)/Contents/Resources
	lipo -create $(addprefix bin/$(BINARY)-,$(MACCPUS)) -output $(APP)/Contents/MacOS/$(BINARY)
	$(RM) $(addprefix bin/$(BINARY)-,$(MACCPUS))
	cp packaging/macos/fairbird.icns $(APP)/Contents/Resources/
	sed 's/@VERSION@/$(APPVERSION)/g' packaging/macos/Info.plist > $(APP)/Contents/Info.plist
	printf 'APPLfbrd' > $(APP)/Contents/PkgInfo
	codesign --force --sign - $(APP)
	cp $(APP)/Contents/MacOS/$(BINARY) bin/$(BINARY)

# lazbuild decides what to recompile from the .pas timestamps alone, so a form edited on
# its own relinks the binary without rebuilding the resource that holds it.  Touching the
# unit that owns a newer .lfm makes the dependency real.
forms:
	@for f in *.lfm; do \
	    [ -f "$$f" ] || continue; \
	    u=$${f%.lfm}.pas; \
	    if [ -f "$$u" ] && [ "$$f" -nt "$$u" ]; then touch "$$u"; fi; \
	done

# Rebuilds the embedded resource: the manifest, the program icon, the logo and one PNG per
# icon.  icons/*.png and $(PROJECT).res are committed, so a fresh clone builds with neither
# the icon sets nor fpcres; this runs only when the artwork moves.
res:
	cd packaging/windows && fpcres -of res -o ../../$(PROJECT).res $(PROJECT).rc

# Copies the artwork packaging/icons.map names out of led's and mima's icon folders,
# brings it to 64 pixels (fbicons area-averages it down to the size an image list asks
# for), renders the logo, and regenerates the resource script.
LED_ICONS  ?= $(HOME)/space/git/Project/mima-cleanroom/work/mycode/led/data/icons
MIMA_ICONS ?= $(HOME)/space/git/Project/mima-cleanroom/work/mima/data/icons
ICONSIZE   ?= 64
ICOSIZES   ?= 16 24 32 48 64 128 256

icons:
	@sed 's/#.*//' packaging/icons.map | while read -r name src; do \
	    [ -n "$$name" ] || continue; \
	    set=$${src%%:*}; file=$${src#*:}; \
	    if [ "$$set" = mima ]; then dir="$(MIMA_ICONS)"; else dir="$(LED_ICONS)"; fi; \
	    cp "$$dir/$$file.png" "icons/$$name.png" || exit 1; \
	    convert "icons/$$name.png" -filter Lanczos -resize '$(ICONSIZE)x$(ICONSIZE)>' \
	        -strip "PNG32:icons/$$name.png" || exit 1; \
	done
	inkscape -w 256 -h 256 -o icons/fairbird.png icons/fairbird.svg >/dev/null 2>&1
	@mkdir -p lib/ico
	@for n in $(ICOSIZES); do \
	    inkscape -w $$n -h $$n -o lib/ico/$$n.png icons/fairbird.svg >/dev/null 2>&1; \
	done; \
	convert $(foreach n,$(ICOSIZES),lib/ico/$(n).png) packaging/windows/$(PROJECT).ico
	@{ echo '1 24 "$(PROJECT).manifest"'; \
	   echo 'MAINICON ICON "$(PROJECT).ico"'; \
	   echo 'FBICONPNG 10 "../../icons/fairbird.png"'; \
	   sed 's/#.*//' packaging/icons.map | while read -r name src; do \
	       [ -n "$$name" ] || continue; \
	       echo "FBICON_$$(echo $$name | tr a-z A-Z) 10 \"../../icons/$$name.png\""; \
	   done; } > packaging/windows/$(PROJECT).rc
	@$(MAKE) res

# make pretty: the Pascal sources through the JEDI Code Format tool that comes with
# Lazarus (components/jcf2; run as a tool, never linked or shipped), with
# tools/pretty-pascal.cfg, led's and mima's settings: indentation and spacing only -- no
# capitalization, alignment, sorted uses or re-broken lines.  A jcf on PATH is used;
# otherwise it is built with lazbuild the first time.  It is an LCL program, so it runs
# under xvfb-run when there is no display.
JCF ?= $(or $(shell command -v jcf 2>/dev/null),$(LAZDIR)/components/jcf2/Output/Lazarus/JCF)
PRETTYPAS = $(wildcard *.pas *.lpr tests/*.pas tests/*.lpr)

pretty:
	@if [ ! -x "$(JCF)" ]; then \
	    echo "  building the JEDI Code Format tool"; \
	    $(LAZBUILD) $(LAZFLAGS) $(LAZDIR)/components/jcf2/CommandLine/Lazarus/jcf.lpi >/dev/null || exit 1; \
	fi
	@RUN=; if [ -z "$$DISPLAY" ] && [ "$(WIDGETSET)" = gtk2 ]; then RUN="xvfb-run -a"; fi; \
	$$RUN sh -c 'for f in $(PRETTYPAS); do "$(JCF)" -config=tools/pretty-pascal.cfg -clarify -inplace -y -F "$$f" \
	    > /dev/null 2>&1 || echo "  jcf could not format $$f"; done'
	@echo "  formatted $(words $(PRETTYPAS)) Pascal files"

# A contact sheet of every icon, for reviewing the artwork.
sheet: all
	./bin/$(BINARY)$(EXE) --dump-icons icons.png

# The headless units (no LCL, no widgetset, no display) are tested on their own, so they
# run anywhere, including CI without an X server.  Each tests/*test.lpr is one program.
TESTS = $(basename $(wildcard tests/*test.lpr))
TESTFLAGS = -Mobjfpc -Sh -gl -Ci -Cr -Co -Fu. -FUtests/lib -FEtests

test: test-unit test-self

test-unit:
	@mkdir -p tests/lib
	@for t in $(TESTS); do \
	    echo "  $$t"; \
	    fpc $(TESTFLAGS) -o$$(basename $$t)$(EXE) $$t.lpr > tests/lib/build.log \
	        || { cat tests/lib/build.log; exit 1; }; \
	    ./$$t$(EXE) || exit 1; \
	done

# The window's own check: builds every pane, resolves every icon, and exits with the
# number of failures.  Needs a widgetset (xvfb-run on a machine without a display).
test-self: all
	./bin/$(BINARY)$(EXE) --self-test

clean:
	$(RM) -r lib bin debug tests/lib
	$(RM) $(TESTS) $(addsuffix .exe,$(TESTS))

distclean: clean
	$(RM) -r $(PCP)
	$(RM) icons.png

# Installs into a prefix, for a distribution package or a local ~/.local.
PREFIX  ?= /usr/local
DESTDIR ?=

install: all
	install -Dm755 bin/$(BINARY) $(DESTDIR)$(PREFIX)/bin/$(BINARY)
	install -Dm644 packaging/linux/$(BINARY).desktop \
	    $(DESTDIR)$(PREFIX)/share/applications/$(BINARY).desktop
	install -Dm644 icons/fairbird.png \
	    $(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/$(BINARY).png

uninstall:
	$(RM) $(DESTDIR)$(PREFIX)/bin/$(BINARY)
	$(RM) $(DESTDIR)$(PREFIX)/share/applications/$(BINARY).desktop
	$(RM) $(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/$(BINARY).png

