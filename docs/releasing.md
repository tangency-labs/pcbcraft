# Releasing PCBcraft

PCBcraft shares SolidCraft’s release versioning scheme. The workspace version is
set in `[workspace.package].version` in the root `Cargo.toml` and recorded for
the workspace packages in `Cargo.lock`. A release of version `0.4.0` uses the
tag `v0.4.0`, the title **PCBcraft v0.4.0**, and versioned assets such as
`pcbcraft-0.4.0-windows-x64.zip`. The editor’s app bar, About dialog, and CLI use
the same version. About also shows the full source commit for packaged builds
and builds from a Git checkout. Arch checkout builds use the version as the
base for `pkgver()`, with a Git revision suffix for development builds.

The current [0.4.0 preparation record](releases/0.4.0.md) tracks the candidate notes
and qualification evidence.

Linux RPM and DEB packages install the desktop entry, application icons and
AppStream metadata under `/usr/share`. The metadata associates the `pcbcraft`
package with the PCBcraft name, description and icon for software centers.
Validate packaging changes with `desktop-file-validate` and
`appstreamcli validate --no-net` against the files in `packaging/linux/`.
Software centers can retain cached package details after an update; including
metadata does not guarantee that every local-package preview refreshes immediately.

## Workflows

| Workflow | Purpose |
| --- | --- |
| Release PCBcraft | Manually build the `release` branch and stage or publish a versioned release |
| PCBcraft Nightly | Scheduled or manual rolling builds of `main` |
| Desktop preview packages | Build a selected revision for testing without a release or tag |
| CI | Validate code separately from building releases |
| Publish web app | Deploy a published stable release; invoked automatically or rerun on its tag |

The desktop and browser build workflows are shared implementations. There is
one versioned release entry point, and CI does not stage releases.

## Prepare the version

- After the first stable release, use a minor bump for new capabilities. Use a
  patch bump for fixes to a released version, based on the `release` branch so
  unreleased features on `main` stay out of the patch.
- Set the version in the release preparation PR. Run
  `cargo update --workspace --offline` and verify that the lockfile diff reflects
  the intended workspace version changes. Update the initial `pkgver` in
  `PKGBUILD` to match, with underscores in place of any hyphens for Arch.
  A release candidate can use a workspace version such as `0.4.0-rc.1`.
- Summarize the major changes and compatibility notes under `### X.Y.Z highlights`
  in the Unreleased section of [CHANGELOG.md](../CHANGELOG.md). New GitHub drafts
  use that section, including for `X.Y.Z-rc.N` builds. Links starting with `docs/`
  point to the release tag. A missing, empty or duplicate section stops draft creation.
- Record the reviewed commit and confirm it is the revision to qualify.

## Build and review the draft

For a minor release, advance `release` to the reviewed development changes. For a patch,
merge the reviewed fixes and version update into `release`. Use the normal
review process to reconcile any divergence.

Open **Actions → Release PCBcraft → Run workflow**. The workflow always reads
and builds the current `release` branch, even when launched from `main`; there is
no separate source or tag field to fill in. It pins that commit once and uses it
for every package and the release tag.

The workflow runs Linux, Windows and macOS workspace tests and builds their
packages in parallel from the pinned commit. Upstream runs use Blacksmith,
while forks default to standard GitHub-hosted runners. Linux and Windows
also run Clippy, the short performance harness and repository script regressions;
Linux checks formatting and schemas. Packaging runs its CLI/fixture smoke checks
and verifies the download checksums. Every test platform and package build must
pass before the workflow stages or publishes a release.

Mac previews, nightlies and releases build one universal DMG for Intel and Apple
silicon. Forks select the packaging and release test runner with
`CI_RUNNER_MACOS_RELEASE` and the regular CI runner with `CI_RUNNER_MACOS`.
Set both to the same dedicated label to queue all Mac jobs on one machine.
The default release runner for other forks remains `macos-26`. Self-hosted Macs
need Python 3.12 on PATH, Rust with rustup, and Apple Command Line Tools.
Use trusted branches only and require approval for every external contributor.
Fork Windows release tests have the same 210-minute limit as Windows CI.

Leave **Publish release** unchecked to review the draft and test its downloads.
Select it to publish in the same run after tests and packaging pass; GitHub creates
`vX.Y.Z` at the built commit when the draft is published. Existing published
releases are not replaced, and a moved release branch or tag stops publication.
The release workflow runs its own tests rather than waiting for a separate CI
run. Fork builds use standard GitHub-hosted runners. The real Windows window
presentation smoke test needs a desktop and is not part of this headless release
path. For broader qualification, use **CI → Run workflow** on `release`; that
separate run includes browser/WASI and dependency checks, with the Windows
presentation smoke test on a GitHub-hosted desktop. Pushing `release` does not
also start duplicate CI. Normal `main` and pull-request CI retain their existing
runner configuration.

Rerunning the job for the same commit refreshes draft assets and preserves edits to the notes. Review any
existing draft targeting an older commit before staging a replacement. Published
releases and tags are protected from replacement by the workflow.

Keep workflow edits on `main` before selecting a release candidate that includes
them. GitHub can reject draft creation when the candidate changes workflows
relative to the default branch, since the Actions token cannot write workflows.

[Qualify the downloads](testing/desktop-builds-and-releases.md#qualify-the-downloads)
and review the release notes before publishing a staged draft from GitHub
Releases. When **Publish release** is selected in the workflow, that run publishes
automatically after packaging succeeds.

## Publish the browser app

Publishing the latest stable GitHub release builds and deploys the browser app
from that release tag. Workflow publication explicitly dispatches **Publish web
app** on the new tag because the Actions token does not emit another release
workflow event. If that dispatch fails after the desktop release is published,
rerun **Publish web app** on the published tag; do not rebuild or replace the
release. The tag must match the workspace version in the tagged commit. Pull requests and branch CI still build the browser app for validation.

After this workflow reaches `main`, open the `github-pages` environment in
GitHub's repository settings before publishing the first stable release. Under
**Deployment branches and tags**, add `v*.*.*` as a tag rule and remove the old `main`
branch rule. Deployment jobs queue and run one at a time, so an older build
that finishes late cannot replace a waiting deployment. Each job checks
GitHub's latest stable release and the tagged commit before deploying the site.

## Nightly builds

Scheduled and manual **PCBcraft Nightly** runs build desktop packages from `main`
and update the rolling prerelease under the `nightly` tag after the package checks
pass. The title shows the UTC date of the package refresh, and the release notes
show when the packages were verified and which commit they were built from.
Nightly builds use the workspace version and identify the source commit in the app.
The [desktop builds guide](testing/desktop-builds-and-releases.md#nightlies) shows
how to start a run and find its downloads.
