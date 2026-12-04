# Releasing PCBcraft

PCBcraft shares SolidCraft’s release versioning scheme. The workspace version is
set in `[workspace.package].version` in the root `Cargo.toml` and recorded for
the workspace packages in `Cargo.lock`. A release of version `0.2.0` uses the
tag `v0.2.0`, the title **PCBcraft v0.2.0**, and versioned assets such as
`pcbcraft-0.2.0-windows-x64.zip`. The editor’s app bar, About dialog, and CLI use
the same version. About also shows the full source commit for packaged builds
and builds from a Git checkout. Arch checkout builds use the version as the
base for `pkgver()`, with a Git revision suffix for development builds.

The current [0.2.0 preparation record](releases/0.2.0.md) tracks the candidate notes
and qualification evidence.

## Prepare the version

- After the first stable release, use a minor bump for new capabilities. Use a
  patch bump for fixes to a released version, based on the `release` branch so
  unreleased features on `main` stay out of the patch.
- Set the version in the release preparation PR. Run
  `cargo update --workspace --offline` and verify that the lockfile diff reflects
  the intended workspace version changes. Update the initial `pkgver` in
  `PKGBUILD` to match, with underscores in place of any hyphens for Arch.
  A release candidate can use a workspace version such as `0.2.0-rc.1`.
- The first stable release is planned as `0.2.0`. Record the exact reviewed
  commit and confirm it is the revision to qualify.

## Build and review the draft

Create `release` from the reviewed commit for the first release. For a later
minor release, advance it to the reviewed development changes. For a patch,
merge the reviewed fixes and version update into `release`. Use the normal
review process to reconcile any divergence.

A push to `release` runs full CI and builds the desktop packages from that exact
commit after all checks pass. Release qualification and packaging use Blacksmith
runners. The Windows native-window presentation smoke test remains on a
GitHub-hosted desktop because Blacksmith Windows runners are headless. Normal
`main` and pull-request CI retain their existing runner configuration.

The **Prepare desktop release** job verifies the package checksums and stages a GitHub draft targeting the built commit. You can
also dispatch **CI** with `release` selected. Review the run for the intended
commit before checking its draft.

The job refreshes assets only for a draft targeting the same commit. Review any
existing draft targeting an older commit before staging a replacement. Published
releases and tags are protected from replacement by the workflow.

Keep workflow edits on `main` before selecting a release candidate that includes
them. GitHub can reject draft creation when the candidate changes workflows
relative to the default branch, since the Actions token cannot write workflows.

[Qualify the downloads](testing/desktop-builds-and-releases.md#qualify-the-downloads)
and review the release notes before publishing the draft. Publishing is a
separate maintainer action. GitHub creates the version tag at the draft’s target
commit when it publishes an untagged release.

## Publish the browser app

Publishing the latest stable GitHub release builds and deploys the browser app
from that release tag. The tag must match the workspace version in the tagged
commit. Pull requests and branch CI still build the browser app for validation.

After this workflow reaches `main`, open the `github-pages` environment in
GitHub's repository settings before publishing the first stable release. Under
**Deployment branches and tags**, add `v*.*.*` as a tag rule and remove the old `main`
branch rule. Deployment jobs queue and run one at a time, so an older build
that finishes late cannot replace a waiting deployment. Each job checks
GitHub's latest stable release and the tagged commit before deploying the site.

## Nightly builds

Scheduled and manual **PCBcraft Nightly** runs build desktop packages from `main`
and update the rolling prerelease under the `nightly` tag after the package checks
pass. Nightly builds use the workspace version and identify the source commit in
the app and release notes. The [desktop builds guide](testing/desktop-builds-and-releases.md#nightlies)
shows how to start a run and find its downloads.
