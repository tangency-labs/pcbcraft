#!/usr/bin/env bash
# Stage the checked desktop assets for an exact release commit.
set -euo pipefail

repo="repos/$GITHUB_REPOSITORY"
tag="v$RELEASE_VERSION"
built_sha="${RELEASE_SHA:-$GITHUB_SHA}"
ref="refs/tags/$tag"

release_sha="$(gh api "$repo/git/ref/heads/release" --jq '.object.sha')"
if [[ "$release_sha" != "$built_sha" ]]; then
    echo "Release has moved since this commit was selected. Run Release PCBcraft on the new revision." >&2
    exit 1
fi

existing_ref="$(gh api "$repo/git/matching-refs/tags/$tag" |
    jq -r --arg ref "$ref" '.[] | select(.ref == $ref) | .ref')"
if [[ -n "$existing_ref" ]]; then
    tagged_sha="$(gh api "$repo/commits/$ref" --jq .sha)"
    if [[ "$tagged_sha" != "$built_sha" ]]; then
        echo "Release tag $tag points to $tagged_sha instead of $built_sha." >&2
        exit 1
    fi
fi

release="$(gh api --paginate "$repo/releases?per_page=100" |
    jq -cs --arg tag "$tag" '[.[][] | select(.tag_name == $tag)] |
        if length > 1 then error("Multiple releases use the version tag") else .[0] // {} end')"
if [[ "$release" != '{}' ]]; then
    if ! jq -e '.draft and (.immutable | not)' <<< "$release" > /dev/null; then
        echo "Release $tag is already published or immutable." >&2
        exit 1
    fi
    if [[ -z "$existing_ref" ]] && ! jq -e --arg sha "$built_sha" '.target_commitish == $sha' <<< "$release" > /dev/null; then
        echo "Draft $tag targets a different commit. Review that draft before staging another." >&2
        exit 1
    fi
    gh release upload "$tag" --repo "$GITHUB_REPOSITORY" --clobber release/*
else
    target=(--target "$built_sha")
    if [[ -n "$existing_ref" ]]; then
        target=(--verify-tag)
    fi
    prerelease=()
    if [[ "$RELEASE_VERSION" == *-rc.* ]]; then
        prerelease=(--prerelease)
    fi
    notes="$(python3 "$(dirname "$0")/release_notes.py" "$GITHUB_REPOSITORY" "$RELEASE_VERSION")"
    gh release create "$tag" --repo "$GITHUB_REPOSITORY" "${target[@]}" \
        --draft "${prerelease[@]}" --title "PCBcraft $tag" --notes "$notes" release/*
fi
