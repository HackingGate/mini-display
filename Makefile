# Installs what `cargo build` makes. Packages set PREFIX=/usr and DESTDIR.
PREFIX ?= /usr/local
SBINDIR ?= $(PREFIX)/sbin
DATADIR ?= $(PREFIX)/share/mini-display
DOCDIR ?= $(PREFIX)/share/doc/mini-display
UNITDIR ?= $(PREFIX)/lib/systemd/system
# "no" leaves out the unit for systemd.
SYSTEMD ?= yes
CARGO ?= cargo
CARGO_TARGET_DIR ?= target
# Set CARGO_BUILD_TARGET to build for another machine.
BUILT = $(CARGO_TARGET_DIR)/$(CARGO_BUILD_TARGET)/release
INSTALL = install

build:
	MD_DATADIR=$(DATADIR) $(CARGO) build --release --locked --target-dir $(CARGO_TARGET_DIR)

# `build` comes first, and separately, so that this needs no Rust as root.
install:
	$(INSTALL) -D -m755 $(BUILT)/mini-display $(DESTDIR)$(SBINDIR)/mini-display
	$(INSTALL) -d $(DESTDIR)$(DATADIR)/fonts $(DESTDIR)$(DATADIR)/icons $(DESTDIR)$(DATADIR)/lang $(DESTDIR)$(DATADIR)/themes $(DESTDIR)$(DOCDIR)/examples
	$(INSTALL) -m644 data/default.ini $(DESTDIR)$(DATADIR)
	$(INSTALL) -m644 data/fonts/* $(DESTDIR)$(DATADIR)/fonts
	$(INSTALL) -m644 data/icons/* $(DESTDIR)$(DATADIR)/icons
	$(INSTALL) -m644 data/lang/* $(DESTDIR)$(DATADIR)/lang
	$(INSTALL) -m644 data/themes/* $(DESTDIR)$(DATADIR)/themes
	$(INSTALL) -m644 README.md docs/configuration.md docs/pages.png $(DESTDIR)$(DOCDIR)
	$(INSTALL) -m644 docs/examples/* $(DESTDIR)$(DOCDIR)/examples
ifeq ($(SYSTEMD),yes)
	$(INSTALL) -d $(DESTDIR)$(UNITDIR)
	sed 's|@SBINDIR@|$(SBINDIR)|' systemd/mini-display.service.in \
		>$(DESTDIR)$(UNITDIR)/mini-display.service
endif

.PHONY: build install
