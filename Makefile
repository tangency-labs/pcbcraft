# `make` builds, `make pkg` builds and installs the Arch package (version carries the git hash),
# `make install` is a plain copy install to PREFIX.
PREFIX ?= /usr/local
BIN := target/release

.PHONY: all build install uninstall version check pkg clean

all: build

build:
	cargo build --release --locked -p pcbcraft -p pcbcraft-cli

install: build
	install -Dm755 $(BIN)/pcbcraft $(DESTDIR)$(PREFIX)/bin/pcbcraft
	install -Dm755 $(BIN)/pcbcraft-cli $(DESTDIR)$(PREFIX)/bin/pcbcraft-cli
	install -Dm644 packaging/linux/io.tangencylabs.pcbcraft.desktop $(DESTDIR)$(PREFIX)/share/applications/io.tangencylabs.pcbcraft.desktop
	install -Dm644 LICENSE-MIT $(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-MIT
	install -Dm644 LICENSE-APACHE $(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-APACHE
	install -Dm644 ATTRIBUTION.md $(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/ATTRIBUTION.md

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/pcbcraft $(DESTDIR)$(PREFIX)/bin/pcbcraft-cli
	rm -f $(DESTDIR)$(PREFIX)/share/applications/io.tangencylabs.pcbcraft.desktop
	rm -rf $(DESTDIR)$(PREFIX)/share/licenses/pcbcraft

version:
	@bash -c 'pkgver=0.1.0; startdir=$$PWD; source <(sed -n "/^pkgver()/,/^}/p" PKGBUILD); pkgver'

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked -- --test-threads=4

pkg:
	mkdir -p $(HOME)/.cache/tmp
	TMPDIR=$(HOME)/.cache/tmp makepkg -si -f

clean:
	cargo clean
