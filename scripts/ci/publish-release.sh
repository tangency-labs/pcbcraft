#!/usr/bin/env bash
# Publish only the staged, checked draft for this run's exact release commit.
set -euo pipefail

repo="repos/$GITHUB_REPOSITORY"
tag="v$RELEASE_VERSION"
built_sha="${RELEASE_SHA:-$GITHUB_SHA}"
release_sha="$(gh api "$repo/git/ref/heads/release" --jq '.object.sha')"
if [[ "$release_sha" != "$built_sha" ]]; then
    echo "Release has moved since this commit was built; run the workflow on the new revision." >&2
    exit 1
fi

release="$(gh api --paginate "$repo/releases?per_page=100" |
    jq -cs --arg tag "$tag" '[.[][] | select(.tag_name == $tag)] |
        if length > 1 then error("Multiple releases use the version tag") else .[0] // {} end')"
if ! jq -e '.draft and (.immutable | not)' <<< "$release" > /dev/null; then
    echo "Publication requires a mutable draft targeting the built commit." >&2
    exit 1
fi

ref="refs/tags/$tag"
existing_ref="$(gh api "$repo/git/matching-refs/tags/$tag" |
    jq -r --arg ref "$ref" '.[] | select(.ref == $ref) | .ref')"
if [[ -n "$existing_ref" ]]; then
    tagged_sha="$(gh api "$repo/commits/$ref" --jq '.sha')"
    if [[ "$tagged_sha" != "$built_sha" ]]; then
        echo "Release tag $tag no longer points to the built commit." >&2
        exit 1
    fi
elif ! jq -e --arg sha "$built_sha" '.target_commitish == $sha' <<< "$release" > /dev/null; then
    echo "The draft targets a different commit than the built revision." >&2
    exit 1
fi

gh release edit "$tag" --repo "$GITHUB_REPOSITORY" --draft=false
# GITHUB_TOKEN publication does not trigger a release-event workflow. Explicit
# workflow_dispatch does, and using the tag gives Pages the published revision.
if [[ "$RELEASE_VERSION" != *-rc.* ]]; then
    if ! gh workflow run pages-release.yml --repo "$GITHUB_REPOSITORY" --ref "$tag"; then
        echo "Release $tag is published. Run Publish web app on $tag to retry its browser deployment." >&2
        exit 1
    fi
fi
