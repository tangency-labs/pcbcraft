# Local build from this checkout (see Makefile: `make pkg`).
# Test builds report tag+commits.ghash (.dirty with uncommitted changes), e.g. 0.1.0+g1aed2920.
pkgname=pcbcraft
pkgver=0.1.0
pkgrel=1
pkgdesc="Electronics design that feels like KiCad, built for people and agents to work on the same board"
arch=('x86_64' 'aarch64')
url="https://github.com/tangency-labs/pcbcraft"
license=('MIT' 'Apache-2.0')
depends=('gcc-libs' 'libxkbcommon' 'libxkbcommon-x11' 'wayland' 'libx11' 'libxcb' 'libxcursor' 'libxi' 'vulkan-icd-loader')
makedepends=('rust' 'cargo' 'git')
optdepends=('vulkan-radeon: Vulkan driver for AMD GPUs'
            'vulkan-intel: Vulkan driver for Intel GPUs'
            'nvidia-utils: Vulkan driver for NVIDIA GPUs'
            'xdg-desktop-portal: native file dialogs')
options=('!debug' '!lto')
install=pcbcraft.install
source=()
sha256sums=()

# Version from git. Only the `nightly` tag exists today, so without a v<semver> tag this is the
# manifest version plus the commit hash. Never installs a test build under a plain release version.
pkgver() {
    cd "$startdir"
    local base
    base=$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p}' Cargo.toml | head -1)
    git rev-parse --git-dir >/dev/null 2>&1 || { echo "${base:-$pkgver}"; return; }

    local version meta=() described
    if described=$(git describe --tags --long --match 'v[0-9]*' 2>/dev/null); then
        local rest="${described%-g*}"
        version="${rest%-*}"
        version="${version#v}"
        local count="${rest##*-}"
        (( count > 0 )) && meta+=("$count.g${described##*-g}")
    else
        version="${base:-$pkgver}"
        meta+=("g$(git rev-parse --short HEAD)")
    fi
    # makepkg writes the computed pkgver back to this file. Ignore only that
    # unstaged version change and still detect staged changes or other edits.
    if ! git diff --cached --quiet ||
        ! git diff --quiet -- . ':(top,exclude)PKGBUILD' ||
        ! git diff --quiet -I '^pkgver=[[:alnum:].+_]+$' -- PKGBUILD ||
        [[ $(grep -Ec '^pkgver=[[:alnum:].+_]+$' PKGBUILD) != 1 ]]; then
        meta+=(dirty)
    fi

    if (( ${#meta[@]} )); then
        local IFS=.
        version+="+${meta[*]}"
    fi
    echo "$version"
}

build() {
    cd "$startdir"
    # makepkg-atomic copies the repo into /tmp (RAM-backed), so keep build output on disk.
    # This also keeps the cache between builds.
    export CARGO_TARGET_DIR="${PCBCRAFT_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/pcbcraft-target}"
    export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
    nice -n 10 cargo build --release --locked -p pcbcraft -p pcbcraft-cli
}

package() {
    cd "$startdir"
    local t="${PCBCRAFT_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/pcbcraft-target}/release"
    install -Dm755 "$t/pcbcraft"     "$pkgdir/usr/bin/pcbcraft"
    install -Dm755 "$t/pcbcraft-cli" "$pkgdir/usr/bin/pcbcraft-cli"
    install -Dm644 packaging/linux/io.tangencylabs.pcbcraft.desktop \
        "$pkgdir/usr/share/applications/io.tangencylabs.pcbcraft.desktop"
    install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
    install -Dm644 LICENSE-MIT    "$pkgdir/usr/share/licenses/$pkgname/LICENSE-MIT"
    install -Dm644 LICENSE-APACHE "$pkgdir/usr/share/licenses/$pkgname/LICENSE-APACHE"
    install -Dm644 ATTRIBUTION.md "$pkgdir/usr/share/licenses/$pkgname/ATTRIBUTION.md"
}
