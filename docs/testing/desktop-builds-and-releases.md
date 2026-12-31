# Desktop builds and releases

Run **Desktop preview packages** from GitHub Actions once the workflow is on
the default branch. It builds the selected revision on three runners
in parallel and uploads temporary workflow artifacts. The Nightly and stable
release workflows reuse the same packaging jobs.

The upstream repository uses Blacksmith for packaging and release qualification.
Forks default to standard GitHub-hosted runners without any runner variables.
For packages from a feature or integration branch, select that branch in
**Desktop preview packages**. For a release draft, first point the fork’s
`release` branch at the tested commit and run **Release PCBcraft** from that
branch with **Publish** unchecked. The workflow always builds from `release`
and checks the branch again before staging the draft.

| Target | Package |
| --- | --- |
| Linux x86-64 | AppImage, RPM, DEB, and portable tarball with the editor and CLI, built on Ubuntu 22.04 |
| Windows x64 | Portable ZIP with `pcbcraft.exe` and `pcbcraft-cli.exe`, built with MSVC |
| macOS Intel and Apple silicon | DMG with `PCBCraft.app` and its bundled CLI |

The desktop package shares one engine between the editor and CLI. Keep
`pcbcraft-cli` beside the editor when moving a portable installation. It runs
the adjacent editor with `--cli` before window initialization. For a headless
installation without the editor, download the separate archive ending in
`-cli.tar.gz` on Linux or `-cli.zip` on Windows. A standalone macOS `-cli.zip`
is available only when Developer ID signing and notarization succeed for the
CLI itself. For ad-hoc builds, use the CLI inside the app bundle. Extract
standalone archives to their own directory to keep the two commands separate.
If a Windows supervisor disallows nested jobs, use the standalone CLI so the
supervisor controls the process doing the work directly. On macOS a failed
standalone signing or notarization check omits only the optional ZIP.

Linux packaging strips the staged binaries and keeps the original Cargo outputs
intact. The Linux build keeps line tables, and packaging copies them into
separate debug files before stripping the packaged binaries. The
desktop workflow retains these files in a separate `symbols-` artifact for 14
days. Use the artifact from the same workflow run when investigating a crash;
[Debug a Linux crash](#debug-a-linux-crash) shows how.

Each download group includes `SHA256SUMS.txt`. Packages include the build
revision and the project and dependency notices. The packaging check runs the
CLI and opens the checkout's Sensor Node fixture in a read-only session. macOS
reuses the existing packaging script, which checks the bundle signature. The
preview workflow uses ad-hoc signing on macOS. A broadly distributed macOS
release needs Developer ID signing and notarization. Windows preview binaries
are unsigned.

On Linux x86-64, make the AppImage executable with
`chmod +x ./pcbcraft-<version>-linux-x86_64.AppImage`, then open it. The
AppImage extracts to a private temporary directory while PCBcraft runs and
uses the host’s Linux graphics libraries. Pass `--cli` to run the included CLI,
for example `./pcbcraft-<version>-linux-x86_64.AppImage --cli --version`.
The image is a type 2 AppImage with a zlib-compressed SquashFS payload, so
AppImageLauncher and similar tools can add its menu entry and icon and start it.

Install the Linux RPM on Fedora with `sudo dnf install ./<downloaded-file>.rpm`
or the DEB on Debian or Ubuntu with `sudo apt install ./<downloaded-file>.deb`.
Both packages add a PCBcraft application menu entry with the PCBcraft icon and
make `pcbcraft` and `pcbcraft-cli` available on `PATH`. Editor windows use the
app ID `io.tangencylabs.pcbcraft`, the desktop entry's name, so task managers
show that icon and pin the installed launcher. To use the tarball, extract it and run
`./pcbcraft` from the extracted directory.

The first time you open the AppImage, PCBcraft offers to add itself to your
application menu. **Add to Menu** writes
`io.tangencylabs.pcbcraft.desktop` to your user's applications folder
(`~/.local/share/applications` unless `XDG_DATA_HOME` is set) and a copy of
the icon beside your PCBcraft data. No administrator rights are needed. The
entry starts the AppImage from its current location, so it keeps working after
you close PCBcraft or log out. A menu entry cannot start an AppImage whose
path contains `=` or `%`: rename the folder or file first. **Not Now** asks
again the next time.
**Don’t Ask Again** stops the offer.

Before you add or update the entry, check the path in the dialog. The launcher
runs whatever file is at that path. Keep the AppImage in a folder that only
you or a trusted administrator can change.

To add, update or remove the entry later, choose
**Help → Application Menu Entry…**. After you move or rename the AppImage, open
it from its new location and click **Update Menu Entry**. Until then the menu
hides the entry. **Remove from Menu** deletes the entry and its icon copy, and
PCBcraft no longer offers it at startup. PCBcraft changes only the entry it
wrote. When a DEB or RPM package or another tool, such as AppImageLauncher,
already adds PCBcraft to the menu, PCBcraft shows that entry and leaves it
unchanged.

The title bar, browser favicon and packaged icons use the approved PCBcraft
green/gold board-stack logo. The macOS bundle includes its ICNS. Artwork sources
and regeneration instructions are in [the branding guide](../../assets/branding/README.md).

After moving `PCBCraft.app` to Applications, you can run the macOS CLI directly
from the app bundle.

```sh
/Applications/PCBCraft.app/Contents/MacOS/pcbcraft-cli --version
```

## Update the desktop app

Official desktop packages check GitHub for a newer stable version when you
open PCBcraft and once a day while it stays open. When a release is available,
**Update available** appears in the top bar on Home and in the editor. Click it
to open the update dialog. You can turn off background checks in
**Preferences → Updates**.

To check manually, choose **Help → Check for Updates…** in the editor or
**Check for Updates…** on Home. PCBcraft verifies any package it downloads
against that release’s SHA-256 manifest.
Nightly builds compare their workspace version against the stable release, so
the check won’t offer an older stable build or a second build of the same version.

For a running Linux AppImage, **Install AppImage Update** replaces the verified
image in the same location. Save your work, quit PCBcraft and reopen the image
to run the new version. An image started through AppImageLauncher or a similar
tool offers **Download AppImage…** instead. For DEB and RPM, save the matching package and install
it through the package manager. The Windows ZIP and Linux tarball downloads
can be extracted into a new folder. On macOS, PCBcraft opens the verified disk
image so you can replace the application after quitting.

## Nightlies

The **PCBcraft Nightly** workflow runs daily at 06:23 UTC and builds desktop
packages from `main` on runners for Linux, Windows and macOS.
To start it manually, open [PCBcraft Nightly in Actions](https://github.com/tangency-labs/pcbcraft/actions/workflows/nightly.yml),
click **Run workflow**, select `main`, and click the green **Run workflow** button.
GitHub shows the button to users with write access. The
`pcbcraft-nightly-<commit>-<platform>` artifacts are available on the run for 14 days.
The app bar shows the version and Git's abbreviated commit hash, for example
`v0.1.1 nightly (a1b2c3d)`. Manual preview artifacts are also available for
selected revisions.

When all three platform package builds and their checksum checks succeed, the
workflow advances the [rolling Nightly prerelease](https://github.com/tangency-labs/pcbcraft/releases/tag/nightly)
to the built commit if it descends from the published Nightly. A retry can refresh
the same commit. Full platform tests run separately in CI. The run summary records
successful publication or a skip when a newer Nightly is already published. The
release notes link to the build run, packages and combined checksums. GitHub's Latest release
continues to point to a stable version as the rolling `nightly` tag moves forward.
Nightly RPMs and DEBs use a package revision tied to the Nightly run. The final
release of the same workspace version has a higher package revision.

## Prepare a release

Run **Actions → Release PCBcraft → Run workflow** to build the current `release`
branch. Native workspace tests run on Linux, Windows and macOS in
parallel with packaging. Select **Publish release** to create the version tag and
publish only after all tests and packages pass; leave it unchecked to stage a
draft under the same test gate. No job in this workflow uses GitHub-hosted runners. See [Releasing PCBcraft](../releasing.md) for versioning and the
complete process.

## Build locally

For Windows development, `cargo build --locked -p pcbcraft` produces the debug
editor in `target/debug/pcbcraft.exe`. Check startup both without arguments
(Home) and with a local project path when changing the launcher. Release-build
optimizations can hide excess stack use in the debug startup path.

Run on the target platform with Rust, Cargo, and Python 3.11 or newer. Linux
also needs `readelf` and `strip` from binutils and nFPM. macOS needs the Xcode command-line
tools. Set the macOS deployment target to
match [the bundle packaging script](../../packaging/macos/package.sh) before
building on macOS.

```sh
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
  cargo build --locked --release -p pcbcraft -p pcbcraft-cli -p pcbcraft-cli-bundle
cargo build --locked --release -p pcbcraft-appimage
python3 -B scripts/package-desktop.py linux-x86_64 --bin-dir target/release --output dist/preview --symbols dist/symbols
```

Build the AppImage packager separately because it copies itself into the image
as the runtime. It does not need line tables.

Linux packaging also needs `objcopy`, `nm` and `addr2line` from binutils. It
refuses binaries without line tables, writes the debug files to the new
`--symbols` directory and checks that each stripped binary resolves its `main`
function to its source line. Without `--symbols`, Linux packaging only strips
the packaged binaries. Keep the `--symbols` directory apart from the output
directory. The desktop workflow passes `--symbols` only when the checked-out
packager offers it, so a release commit from before this option still packages
with its own packager. On an AArch64 Linux host, use
`linux-aarch64` in the same commands. Use `windows-x64` on Windows without
`--symbols` or the line-table setting. Choose a new output directory for each run.

### Universal macOS build

On an Intel or Apple silicon Mac with the Apple Command Line Tools installed,
build both targets into the same Cargo target directory.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=11.0 PCBCRAFT_PACKAGED_BUILD=1 cargo build --locked --release \
  --target aarch64-apple-darwin --target x86_64-apple-darwin \
  -p pcbcraft -p pcbcraft-cli -p pcbcraft-cli-bundle
python3 -B scripts/package-desktop.py macos-universal --bin-dir target/release --output dist/preview
```

The packager reads both target trees beside `target/release`. It combines the
editor and its CLI launcher with `lipo`, verifies both architectures before
signing, and runs the bundled CLI on the build host. Executing the other slice
requires a compatible machine.

### Linux on AArch64

PCBcraft builds for 64-bit Arm Linux (`aarch64-unknown-linux-gnu`) from the same
sources and locked dependencies as Linux x86-64. No download is published for
it yet, so build it on an AArch64 host with the commands above and
`linux-aarch64` as the platform. Install the arm64 build of nFPM first. The
result has the same package set as Linux x86-64, built for AArch64: an AppImage,
RPM, DEB, a portable tarball and the standalone CLI tarball. The DEB is marked
`arm64` and the RPM `aarch64`.

The update check offers no package on this platform, because a release has
none. Build the newer revision from source to update.

## Debug a Linux crash

Each Linux binary carries a GNU build ID, which `readelf --notes` prints. The
`symbols-` artifact stores one debug file per binary under
`.build-id/<first two digits>/<remaining digits>.debug`. Its `BUILD.txt`
lists the revision, target and build ID of each packaged binary, so symbols
from another build of the same version cannot be mistaken for a match. A
release commit packaged before the `--symbols` option gives the same tree
without `BUILD.txt`.

Extract the artifact to a folder such as `symbols`, then start GDB with that
folder as its debug file directory:

```sh
gdb -iex "set debug-file-directory $PWD/symbols" ./pcbcraft
```

GDB finds the debug file whose build ID matches the binary. Backtraces then show
source files and line numbers, for example
`main () at apps/pcbcraft/src/main.rs:87`, and `info line pcbcraft::main`
prints `Line 81 of "apps/pcbcraft/src/main.rs"`. When the folder has no file for
that build ID, frames show addresses only and `info line pcbcraft::main`
reports `Function "pcbcraft::main" not defined.` A file from another build is
skipped with the warning `has a different build-id, file skipped`. Check that
the build ID in `BUILD.txt` matches `readelf --notes` for the binary and
download the artifact from the run that built it.

## Qualify the downloads

On each target, verify the checksum, then install the RPM or DEB, extract the
ZIP or tarball, or mount the DMG. Launch the editor and open a local project
offline. You can use `examples/sensor-node.pc` from the source checkout. Save
an edit to a separate path and reopen it. Make another edit and confirm that
closing with unsaved changes prompts before discarding them.

Record the supported platform, build revision and qualification results before
publishing a draft GitHub release or linking public downloads. Track preview
acceptance under [#91](https://github.com/tangency-labs/pcbcraft/issues/91).
