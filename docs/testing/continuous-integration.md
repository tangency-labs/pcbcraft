# Continuous integration

PRs use staged validation so development pushes do not repeat the complete suite.
Drafts skip CI jobs. Ready code PRs run repository checks, formatting and Clippy
across all native workspace targets, including test code. The quick job treats
warnings as errors without running the tests. Adding `approved-for-ci` enables the `linux-tests` job
with Clippy and tests for the affected packages and their dependents. The
aggregate `checks` result reports whether the selected stage passed.

## README badge

The badge tracks the latest push to `main`. Yellow indicates a queued or
running build. Click the badge for the live run list if the image is cached.
The **Update main CI badge** workflow queries Actions at each transition so
an older build finishing cannot overwrite the latest result. It publishes
only `ci.svg` on the dedicated `ci-badge` branch. To refresh the image after
a publication failure, run that workflow manually from `main`.

## What runs when

The table describes upstream runs. Forks default to standard GitHub-hosted
runners for release CI, desktop packages and browser deployment builds.

| Stage/event | Work |
| --- | --- |
| Draft PR | No CI jobs |
| Documentation-only PR | Markdown, schemas and Python/Node repository checks |
| Code PR without `approved-for-ci` | Repository checks, formatting and workspace Clippy with `--all-targets` |
| Code PR with `approved-for-ci` | Repository checks, formatting, affected-package Clippy and unit/integration tests, plus command-contract comparison |
| PR changing Cargo manifests, Cargo.lock or deny.toml | Dependency license/source/ban checks in addition to its selected stage |
| Main code push, merge group or manual CI run | Full native workspace suite, doctests and opt-in harness; Windows and macOS tests, browser packaging, WASI and dependency checks |
| Manual CI run on `release` | Full CI on Blacksmith, with the native Windows presentation smoke test on a GitHub-hosted desktop |
| Manual Release PCBcraft run | Blacksmith native workspace tests and packages in parallel; all must pass before a draft or publication and version tag |
| Unrelated label change on an approved PR | Repository checks and reuse of an actual approved native pass for the identical head and merge commit; no new native build |

Automatic PR triage labels run when GitHub requests PR CI. The triage workflow
uses GitHub's API to match the open PR to the source branch and exact revision.
It reads PR metadata without checking out contributor code or using CI
artifacts. New and reopened issues trigger triage directly.

The **Clear follow-up label** workflow listens for PR CI requests through
`workflow_run`. Requests from the same source repository and branch run
one at a time with up to 100 jobs waiting. The job checks GitHub's PR
association when available. For forks without an association it looks for a
single PR from the same repository and branch open at the time of the request,
including PRs closed since then. The PR must still be open at the same head
commit. Ambiguous matches, stale revisions and branch histories of 100 or more
PRs skip cleanup. A later CI request can retry a missed transition.

The trusted job has only `pull-requests: write` and must never check out or run
contributor code, consume PR artifacts or interpolate PR data into shell
commands. CI provides the trigger only. Readiness comes from the PR timeline,
and formal reviews remain unchanged.

Before each deletion, including one retry after a transient error, it checks
that the PR is open, out of Draft, at the same head revision and still carries
`review: needs follow-up`. A reopen at or after the request timestamp skips
cleanup because GitHub clears the previous closure timestamp on reopen.
The latest relevant event among the last 100 label additions and readiness
events must be a readiness event. A later follow-up label takes precedence.
GitHub deletes by label name, so a manual reapplication between the last read
and deletion can still race. If that happens, reapply the label after the run.

Windows and macOS tests, browser packaging, WASI, doctests and the opt-in performance harness do
not run on ordinary PR events, even after approval. Removing `approved-for-ci`
returns later pushes to quick feedback. Adding it enables affected native tests;
it does not start the broad platform suite. Use Actions → CI → Run workflow on a
branch when a full run is needed before merge.

A green PR result means its selected checks passed, not that every platform was
qualified. PCBcraft currently has no merge queue or branch protection. Full
coverage therefore runs after code lands on main, unless requested
manually beforehand. If a merge queue is enabled later, the existing merge-group
trigger runs the full suite before its group lands. This policy reduces PR work;
it does not establish a faster full cold build or enforce a GitHub merge rule.

## Package selection and failure handling

Selection reads NUL-delimited Git paths with renames disabled, checking both sides
of a rename. Approved native checks use Cargo metadata to find each source file's
workspace package and transitively include packages that depend on it. Normal,
build, dev, optional and target-specific dependencies are included conservatively;
renamed dependencies retain their original package identity. An app-only source
change selects `pcbcraft-app`, `pcbcraft` and `pcbcraft-web`.

Root/configuration changes, manifests, fixtures, scripts, removed owners or
missing Git history select the entire native workspace. They cannot select an
empty suite. PR tests use Cargo's [`--tests` target selection](https://doc.rust-lang.org/cargo/commands/cargo-test.html#target-selection)
for unit and integration tests; full events retain default target selection,
including doctests, and also run the opt-in performance harness. No Rust test is
deleted or newly ignored.

The aggregate rejects failed, cancelled, missing or unexpectedly skipped jobs and
malformed stage outputs. Unrelated labels cannot turn a quick pass into approved
native coverage. A read-only waiter accepts only an existing successful run with
all approved native jobs successful, the identical head SHA and the identical
checked-out merge SHA recorded in the run title. It waits at most an hour for an
existing run, never starts a build, and fails closed on API errors, revoked
approval, stale revisions or missing results. Approval-label events and new
pushes supersede prior PR work; unrelated labels cannot cancel a real build.

## Full builds, desktop platforms and caches

The `web` job builds the release site once from the exact tested commit. It
stages that output for Pages on public-repository main pushes and manual full
CI runs on main. Deployment requires both the web build and the aggregate
`checks` job to succeed, and checks main again before publishing so a
superseded revision is skipped. A Pages artifact upload failure surfaces in
deployment while desktop nightlies can continue. PR, scheduled, and
documentation-only runs skip publication.

Full runs retain the complete Windows workspace suite, both Windows Clippy
passes, Python/Node regressions and the opt-in harness. Windows checkouts keep
`core.autocrlf=true`; Git attributes protect recorded evidence bytes. The build
job stages the native-window lifecycle executable reported by Cargo during
the workspace tests, so the desktop smoke job uses that build.
A separate GitHub Windows desktop runs that normally opt-in test with DX12/FXC
and a 180-second deadline. Zero tests or a nonzero exit fail, and only the owned
process is killed on timeout. This checks frame delivery, window lifetimes and
close cancellation, not endurance or physical input latency.

The macOS job runs the Rust workspace suite, including the desktop launcher and
app title-bar tests. Visual and pointer-interaction checks on a macOS desktop
still require a separate run.

The Cargo `ci` profile retains assertions and overflow checks, disables incremental
builds, and uses reduced debug metadata with optimized dependencies. Shipping
release and ordinary development profiles are unchanged. Native Linux, Windows,
macOS and browser WebAssembly restore one shared Cargo source snapshot. The
Linux test job refreshes it weekly on successful main runs. The snapshot contains
registry downloads and Git objects, so Cargo can fetch any new locked inputs
from the restored snapshot. The archive unpacks into a Cargo home outside the
checkout so Cargo resolves nested Git dependency workspaces independently.

Native Windows CI uses a 2 GiB sccache for all eligible Rust compilations.
A change to `Cargo.lock` refreshes its archive key. Other targets using the
shared cache action keep a 1 GiB cache for libraries from the SolidCraft Git
repository, including SolidCore, keyed by their pinned revisions.
When a key changes, CI can restore an older archive for the same cache version,
platform, target and toolchain. sccache checks individual compiler inputs
before reuse, and successful main builds can publish under the new key. GitHub handles eviction
of older archives. Linux quick and native checks share a cache, and PRs restore
without publishing. WASI retains its separate compiled dependency cache.

In full CI, the Linux, Windows and macOS test jobs each have 150 minutes for
compilation, tests and cache upload. Quick Linux checks have 30 minutes and
affected-package Linux checks have 90 minutes to allow for cold runs. The default
runners are `ubuntu-latest`, `windows-latest` and `macos-latest`.
`CI_RUNNER`, `CI_RUNNER_WINDOWS` and `CI_RUNNER_MACOS` select provisioned runners.
Custom Windows builds must be x64 MSVC executables compatible with the presenting
`windows-latest` desktop. `CI_BUILD_JOBS` defaults to four on Linux, and
`CI_BUILD_JOBS_WINDOWS` and `CI_BUILD_JOBS_MACOS` default to two.
Set `CI_BUILD_JOBS_LINUX` to override `CI_BUILD_JOBS` for the native Linux test job
without changing parallelism for WebAssembly or the web build.

## Scheduled fuzzing

The separate `Fuzz` workflow fuzzes the Altium ASCII reader
(`crates/altium-ascii`) for one hour each week, and for a chosen number of seconds
when started by hand. It never runs on pull requests. The harness in
`crates/altium-ascii/fuzz` has its own Cargo workspace and needs nightly Rust and
`cargo-fuzz`. Main workspace commands do not build the fuzz package, and the main
lock file is unchanged. `cargo test --workspace` now runs the reader's regression
tests in `crates/altium-ascii/tests/fuzz_regressions.rs`.

A fuzz run fails on a panic, a broken reader property, an input that takes over 10 seconds, a single
allocation over 256 MiB or more than 2 GiB in use, and uploads the failing input.
The seed corpus is synthetic. Failing inputs belong in
`crates/altium-ascii/fuzz/regressions`, where the ordinary test run checks them
with the same property, together with the seeds and their cut and changed copies.
Locally, from `crates/altium-ascii`:

```sh
mkdir -p fuzz/corpus/ascii_reader
cargo +nightly fuzz run ascii_reader fuzz/corpus/ascii_reader fuzz/seeds
```

New inputs go to the first, ignored, directory.

## Evidence and scope

The previous [baseline run](https://github.com/tangency-labs/pcbcraft/actions/runs/44153702095)
took 35.4 minutes on Windows and 20.2 minutes for Linux checks. The initial staged
[quick compile job](https://github.com/tangency-labs/pcbcraft/actions/runs/44183500650)
passed in 3m28s without a restored cache, while expensive jobs were skipped. Its
old approval-required error is removed by this revision. These observations are
not a controlled full-build comparison; Windows full-build runtime remains an
unresolved cost for the broad suite.

This work is separate from the investigation/container work in
[#399](https://github.com/tangency-labs/pcbcraft/issues/399). Policy tests cover
stages, package consumers, label changes, unknown inputs, strict completion and
exact-revision reuse. Actual full Windows desktop qualification requires a full
hosted run; local Linux results do not establish it.

The [desktop builds guide](desktop-builds-and-releases.md) covers the manual
preview workflow and the standalone Nightly workflow. Nightly builds and
publishes desktop packages from `main` independently of the full CI suite.

Versioned releases use the standalone **Release PCBcraft** workflow. It selects
and pins the current `release` commit, tests the native workspace on all three
platforms, builds the packages and stages or publishes only when all
those jobs pass. Release branch pushes do not trigger a duplicate CI run, and CI
does not stage releases or gate that workflow. The release tests do not run the
desktop-only Windows window presentation smoke test. See
[Releasing PCBcraft](../releasing.md) for versioning and publication.
