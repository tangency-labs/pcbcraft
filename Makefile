# `make` builds, `make pkg` builds and installs the Arch package (version carries the git hash),
# `make install` is a plain copy install to PREFIX.
PREFIX ?= /usr/local
# Give Cargo the same target directory that the copy install reads.
TARGET_DIR := $(or $(PCBCRAFT_TARGET_DIR),$(CARGO_TARGET_DIR),$(CARGO_BUILD_TARGET_DIR),target)
BIN := $(TARGET_DIR)/release

.PHONY: all build install uninstall version check pkg clean

all: build

build:
	cargo build --release --locked --target-dir "$(TARGET_DIR)" -p pcbcraft -p pcbcraft-cli -p pcbcraft-cli-bundle

install: build
	install -s -Dm755 -- "$(BIN)/pcbcraft" "$(DESTDIR)$(PREFIX)/bin/pcbcraft"
	install -s -Dm755 -- "$(BIN)/pcbcraft-cli-bundle" "$(DESTDIR)$(PREFIX)/bin/pcbcraft-cli"
	install -Dm644 -- "packaging/linux/io.tangencylabs.pcbcraft.desktop" "$(DESTDIR)$(PREFIX)/share/applications/io.tangencylabs.pcbcraft.desktop"
	install -Dm644 -- "crates/app/assets/icon/io.tangencylabs.pcbcraft.svg" "$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.tangencylabs.pcbcraft.svg"
	install -Dm644 -- "crates/app/assets/icon/io.tangencylabs.pcbcraft-256.png" "$(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/io.tangencylabs.pcbcraft.png"
	install -Dm644 -- "LICENSE-MIT" "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-MIT"
	install -Dm644 -- "LICENSE-APACHE" "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-APACHE"
	install -Dm644 -- "ATTRIBUTION.md" "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/ATTRIBUTION.md"

uninstall:
	rm -f -- "$(DESTDIR)$(PREFIX)/bin/pcbcraft" "$(DESTDIR)$(PREFIX)/bin/pcbcraft-cli"
	rm -f -- "$(DESTDIR)$(PREFIX)/share/applications/io.tangencylabs.pcbcraft.desktop"
	rm -f -- "$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.tangencylabs.pcbcraft.svg" "$(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/io.tangencylabs.pcbcraft.png"
	rm -f -- "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-MIT" "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/LICENSE-APACHE" "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft/ATTRIBUTION.md"
	@rmdir -- "$(DESTDIR)$(PREFIX)/share/licenses/pcbcraft" 2>/dev/null || true

version:
	@bash -c 'startdir=$$PWD; source ./PKGBUILD; pkgver'

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked --target-dir "$(TARGET_DIR)" -- -D warnings
	cargo test --workspace --locked --target-dir "$(TARGET_DIR)" -- --test-threads=4

pkg:
	mkdir -p -- "$(HOME)/.cache/tmp"
	TMPDIR="$(HOME)/.cache/tmp" makepkg -si -f

clean:
	cargo clean --target-dir "$(TARGET_DIR)"
