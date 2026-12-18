#!/usr/bin/env bash
set -euo pipefail

# Always read the latest push. An older run can finish after a newer one starts.
run=$(gh api --method GET "repos/$GITHUB_REPOSITORY/actions/workflows/ci.yml/runs" \
    -f branch=main -f event=push -F per_page=1 --jq '.workflow_runs[0] | .conclusion // .status')
case "$run" in
    requested|queued|pending|waiting) status=queued color='#f2cc60' ink='#24292f' ;;
    in_progress) status=building color='#f2cc60' ink='#24292f' ;;
    success) status=passing color='#238636' ;;
    failure|timed_out|startup_failure|action_required) status=failing color='#cf222e' ;;
    cancelled|skipped|neutral|stale) status="$run" color='#6e7781' ;;
    *) echo "No recognized CI status for main" >&2; exit 1 ;;
esac

# Build a single-file tree without checking out or executing the badge branch.
# A new branch starts with an orphan commit. Subsequent pushes are fast-forward only.
ref=refs/heads/ci-badge
remote="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY.git"
cd "$(mktemp -d "$RUNNER_TEMP/ci-badge.XXXXXXXX")"
git init --quiet --bare
git config credential.helper '!gh auth git-credential'
blob=$(git hash-object -w --stdin <<SVG
<svg xmlns="http://www.w3.org/2000/svg" width="90" height="20" role="img" aria-label="CI: $status">
  <title>CI: $status</title>
  <rect width="90" height="20" rx="3" fill="#555"/>
  <path d="M26 0h61a3 3 0 0 1 3 3v14a3 3 0 0 1-3 3H26z" fill="$color"/>
  <g fill="#fff" font-family="Verdana,sans-serif" font-size="11" text-anchor="middle">
    <text x="13" y="14">CI</text>
    <text fill="${ink:-#fff}" x="58" y="14">$status</text>
  </g>
</svg>
SVG
)
tree=$(printf '100644 blob %s\tci.svg\n' "$blob" | git mktree)
parent=()
existing=$(git ls-remote --heads "$remote" "$ref")
if [[ -n "$existing" ]]; then
    git fetch --quiet --depth=1 "$remote" "$ref"
    if [[ $(git rev-parse 'FETCH_HEAD^{tree}') == "$tree" ]]; then
        exit 0
    fi
    parent=(-p FETCH_HEAD)
fi
commit=$(git -c user.name='github-actions[bot]' \
    -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
    commit-tree "$tree" "${parent[@]}" -m "Main CI: $status")
git push "$remote" "$commit:$ref"
