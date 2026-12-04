# Desktop builds and releases

Run **Desktop preview packages** from GitHub Actions once the workflow is on
the default branch. It builds the selected revision on three native runners in
parallel and uploads temporary workflow artifacts. The nightly and release
jobs reuse this build.

| Target | Package |
| --- | --- |
| Linux x86-64 | RPM, DEB, and portable tarball with the editor and CLI, built on Ubuntu 22.04 |
| Windows x64 | Portable ZIP with `pcbcraft.exe` and `pcbcraft-cli.exe`, built with MSVC |
| macOS Apple silicon | DMG with `PCBCraft.app` and its bundled CLI |

Each download group includes `SHA256SUMS.txt`. Packages include the build
revision and the project and dependency notices. The packaging check runs the
CLI and opens the checkout's Sensor Node fixture in a read-only session. macOS
reuses the existing packaging script, which checks the bundle signature. The
preview workflow uses ad-hoc signing on macOS. A broadly distributed macOS
release needs Developer ID signing and notarization. Windows preview binaries
are unsigned.

Install the Linux RPM on Fedora with `sudo dnf install ./<downloaded-file>.rpm`
or the DEB on Debian or Ubuntu with `sudo apt install ./<downloaded-file>.deb`.
Both packages add a PCBcraft application menu entry and make `pcbcraft` and
`pcbcraft-cli` available on `PATH`. To use the tarball, extract it and run
`./pcbcraft` from the extracted directory.

After moving `PCBCraft.app` to Applications, you can run the macOS CLI directly
from the app bundle.

```sh
/Applications/PCBCraft.app/Contents/MacOS/pcbcraft-cli --version
```

## Nightlies

The **PCBcraft Nightly** workflow runs daily at 06:23 UTC and builds desktop
packages from `main` on Blacksmith runners for Linux, Windows and macOS.
To start it manually, open [PCBcraft Nightly in Actions](https://github.com/tangency-labs/pcbcraft/actions/workflows/nightly.yml),
click **Run workflow**, select `main`, and click the green **Run workflow** button.
GitHub shows the button to users with write access. The
`pcbcraft-nightly-<commit>-<platform>` artifacts are available on the run for 14 days.
The app bar shows the version and Git's abbreviated commit hash, for example
`v0.1.1 nightly (a1b2c3d)`. Manual preview artifacts are also available for
selected revisions.

When all three platform package builds and their checksum checks succeed and
the commit is still at the tip of `main`, the workflow updates the rolling
[Nightly prerelease](https://github.com/tangency-labs/pcbcraft/releases/tag/nightly).
Full platform tests run separately in CI. The run summary records whether
publication succeeded or was skipped because `main` moved. The release notes
link to the build run, packages and combined checksums. GitHub's Latest release
continues to point to a stable version as the rolling `nightly` tag moves forward.
Nightly RPMs and DEBs use a package revision tied to the Nightly run. The final
release of the same workspace version has a higher package revision.

## Prepare a release

Stable desktop release packages use the same Blacksmith runners as Nightly.
Standalone desktop previews use GitHub-hosted runners.

See [Releasing PCBcraft](../releasing.md) for workspace versioning, release
branch qualification, and GitHub draft publication.

## Build locally

For Windows development, `cargo build --locked -p pcbcraft` produces the debug
editor in `target/debug/pcbcraft.exe`. Check startup both without arguments
(Home) and with a local project path when changing the launcher. Release-build
optimizations can hide excess stack use in the debug startup path.

Run on the target platform with Rust, Cargo, and Python 3.11 or newer. Linux
also needs `readelf` from binutils and nFPM. macOS needs the Xcode command-line
tools. Set the macOS deployment target to
match [the bundle packaging script](../../packaging/macos/package.sh) before
building on macOS.

```sh
cargo build --locked --release -p pcbcraft -p pcbcraft-cli
python3 -B scripts/package-desktop.py linux-x86_64 --bin-dir target/release --output dist/preview
```

Use `windows-x64` or `macos-aarch64` for those native platforms. On Windows,
use `python` if the interpreter is installed under that name. If Cargo uses a
different target directory, point `--bin-dir` at its release directory. Choose
a new output directory for each run.

## Qualify the downloads

On each target, verify the checksum, then install the RPM or DEB, extract the
ZIP or tarball, or mount the DMG. Launch the editor and open a local project
offline. You can use `examples/sensor-node.pc` from the source checkout. Save
an edit to a separate path and reopen it. Make another edit and confirm that
closing with unsaved changes prompts before discarding them.

Record the supported platform, build revision and qualification results before
publishing a draft GitHub release or linking public downloads. Track preview
acceptance under [#91](https://github.com/tangency-labs/pcbcraft/issues/91).
