# What the distribution packages install, and where. One place for all three formats
# (packaging/arch, packaging/rpm, packaging/deb), and usable by hand:
#
#   cargo build --release && (cd ui && cargo build --release)
#   sudo make -f packaging/Makefile install-daemon install-ui PREFIX=/usr/local
#
# Run from the top of the source tree. All three formats install the documentation with
# install-doc; RPM and DEB place the licence files the way their format wants it, Arch uses
# install-licenses-* here.

PREFIX ?= /usr
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
DOCDIR ?= $(DATADIR)/doc/gamecore
LICENSEDIR ?= $(DATADIR)/licenses
SYSCONFDIR ?= /etc
UNITDIR ?= $(PREFIX)/lib/systemd/system
DESTDIR ?=

# Where cargo left the programs
TARGET ?= target/release
UI_TARGET ?= ui/target/release

# Top-level assignments the installed configuration has active instead of commented out, each
# one in single quotes, e.g. CONFIG_SET="'write_group = \"sudo\"'" (see default-config.sh)
CONFIG_SET ?=
# The profiles the installed configuration has active: what `gamecore template wine` prints
CONFIG_TEMPLATE ?= src/templates/wine.toml

# Where cargo unpacked the crates it compiled; their licence texts go into the packages
CRATE_SOURCES ?= $(wildcard $(or $(CARGO_HOME),$(HOME)/.cargo)/registry/src/*)

APP_ID = io.github.dmopp.GameCore
unit = $(DESTDIR)$(UNITDIR)/gamecore.service
config = $(DESTDIR)$(SYSCONFDIR)/gamecore/config.toml

.PHONY: install-daemon install-ui install-doc install-licenses-daemon install-licenses-ui

# data/gamecore.service is written for copying by hand: it opens with instructions for that
# and starts the program from /usr/local/bin. The package says where it is from instead and
# names the installed program (ExecStart=, ExecStopPost=); everything else stays as it is.
install-daemon:
	install -Dm755 $(TARGET)/gamecore $(DESTDIR)$(BINDIR)/gamecore
	install -d $(DESTDIR)$(UNITDIR)
	{ echo '# GameCore as a system service, installed by the package. Do not edit: use'; \
	  echo '# "systemctl edit gamecore" for changes. docs/service.md gives the reason'; \
	  echo '# for every line.'; \
	  echo; \
	  sed -e '1,/^$$/d' -e 's|^\(Exec[A-Za-z]*=\)/usr/local/bin/gamecore |\1$(BINDIR)/gamecore |' \
	      data/gamecore.service; } > $(unit)
	chmod 644 $(unit)
	grep -qx 'ExecStart=$(BINDIR)/gamecore run' $(unit)
	grep -qx 'ExecStopPost=$(BINDIR)/gamecore restore-leftovers' $(unit)
ifneq ($(BINDIR),/usr/local/bin)
	! grep -q /usr/local/bin $(unit)
endif
	grep -qx '\[Unit\]' $(unit)
	install -d $(DESTDIR)$(SYSCONFDIR)/gamecore
	if [ -e $(config) ]; then \
	    echo '$(config) is there already and stays as it is'; \
	else \
	    sh packaging/default-config.sh -t $(CONFIG_TEMPLATE) config.example.toml $(CONFIG_SET) \
	        > $(config) && chmod 644 $(config); \
	fi

install-ui:
	install -Dm755 $(UI_TARGET)/gamecore-ui $(DESTDIR)$(BINDIR)/gamecore-ui
	install -Dm644 data/$(APP_ID).desktop -t $(DESTDIR)$(DATADIR)/applications
	install -Dm644 data/$(APP_ID).metainfo.xml -t $(DESTDIR)$(DATADIR)/metainfo
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg \
	    -t $(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps
	install -Dm644 data/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
	    -t $(DESTDIR)$(DATADIR)/icons/hicolor/symbolic/apps

# The documentation as it lies in the source tree, so that its relative links work: the README
# and what it links to beside it, the topic pages of docs/ and their images. docs/releases (the
# texts of the GitHub releases) stays out.
install-doc:
	install -Dm644 README.md CHANGELOG.md SECURITY.md config.example.toml -t $(DESTDIR)$(DOCDIR)
	install -Dm644 $(wildcard docs/*.md) -t $(DESTDIR)$(DOCDIR)/docs
	install -Dm644 $(wildcard docs/images/*.png) docs/images/README.md -t $(DESTDIR)$(DOCDIR)/docs/images

# LICENSE, and next to it the licence texts of the crates linked into the program
install-licenses-daemon:
	install -Dm644 LICENSE -t $(DESTDIR)$(LICENSEDIR)/gamecore
	sh packaging/third-party-licenses.sh Cargo.toml $(CRATE_SOURCES) \
	    > $(DESTDIR)$(LICENSEDIR)/gamecore/THIRD-PARTY-LICENSES
	chmod 644 $(DESTDIR)$(LICENSEDIR)/gamecore/THIRD-PARTY-LICENSES

install-licenses-ui:
	install -Dm644 LICENSE -t $(DESTDIR)$(LICENSEDIR)/gamecore-ui
	sh packaging/third-party-licenses.sh ui/Cargo.toml $(CRATE_SOURCES) \
	    > $(DESTDIR)$(LICENSEDIR)/gamecore-ui/THIRD-PARTY-LICENSES
	chmod 644 $(DESTDIR)$(LICENSEDIR)/gamecore-ui/THIRD-PARTY-LICENSES
