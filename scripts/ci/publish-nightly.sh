#!/usr/bin/env bash
# Publish checksummed desktop artifacts without moving the Nightly tag backward.
set -euo pipefail
shopt -s nullglob

repo="repos/$GITHUB_REPOSITORY"
prefix="pcbcraft-nightly-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
release_url="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/releases/tag/nightly"

report_publication() {
    printf '%s\n' "$1" | tee -a "$GITHUB_STEP_SUMMARY"
}

collect() {
    local platform="$1" directory pattern
    shift
    directory="packages/pcbcraft-nightly-$GITHUB_SHA-$platform"
    (cd "$directory" && sha256sum --check --strict SHA256SUMS.txt)
    local matches=()
    for pattern in "$@"; do
        matches=("$directory"/$pattern)
        if [[ "${#matches[@]}" != 1 ]]; then
            echo "Expected one Nightly package matching $pattern for $platform." >&2
            exit 1
        fi
        cp -- "${matches[0]}" "nightly-assets/$prefix-${matches[0]##*/}"
    done
}

release="$(gh api --paginate "$repo/releases?per_page=100" --jq '.[] | select(.tag_name == "nightly")' |
    jq -cs 'if length > 1 then error("Multiple releases use the nightly tag") else .[0] // {} end')"
if [[ "$release" != '{}' ]]; then
    if ! jq -e '.prerelease and (.immutable | not)' <<< "$release" > /dev/null; then
        echo "The nightly tag is already in use by a release that cannot be rolled forward." >&2
        exit 1
    fi
fi

tag_sha="$(gh api "$repo/git/matching-refs/tags/nightly" \
    --jq '.[] | select(.ref == "refs/tags/nightly") | .object.sha')"
if [[ "$release" == '{}' && -n "$tag_sha" && "$tag_sha" != "$GITHUB_SHA" ]]; then
    echo "The nightly tag already points to another commit without a Nightly release." >&2
    exit 1
fi

# The publish job is serialized. A retry at the same commit can repair a release
# whose tag moved before its notes were updated.
if [[ -n "$tag_sha" && "$tag_sha" != "$GITHUB_SHA" ]]; then
    ordering="$(gh api "$repo/compare/$tag_sha...$GITHUB_SHA?per_page=1" --jq '.status')"
    case "$ordering" in
        ahead) ;;
        behind)
            report_publication "Nightly was not published because the [rolling prerelease]($release_url) already points to the newer commit \`$tag_sha\`."
            exit 0
            ;;
        *)
            echo "Cannot advance Nightly from $tag_sha to $GITHUB_SHA (GitHub comparison: $ordering)." >&2
            exit 1
            ;;
    esac
fi

mkdir nightly-assets
collect linux-x86_64 'pcbcraft-*-linux-x86_64.AppImage' 'pcbcraft-*-linux-x86_64.tar.gz' 'pcbcraft-*-linux-x86_64.deb' 'pcbcraft-*-linux-x86_64.rpm' 'pcbcraft-*-linux-x86_64-cli.tar.gz'
collect windows-x64 'pcbcraft-*-windows-x64.zip' 'pcbcraft-*-windows-x64-cli.zip'
mac_packages=('pcbcraft-*-macos-aarch64.dmg')
if compgen -G "packages/pcbcraft-nightly-$GITHUB_SHA-macos-aarch64/pcbcraft-*-macos-aarch64-cli.zip" >/dev/null; then
    mac_packages+=('pcbcraft-*-macos-aarch64-cli.zip')
fi
collect macos-aarch64 "${mac_packages[@]}"
mac_packages=('pcbcraft-*-macos-x86_64.dmg')
if compgen -G "packages/pcbcraft-nightly-$GITHUB_SHA-macos-x86_64/pcbcraft-*-macos-x86_64-cli.zip" >/dev/null; then
    mac_packages+=('pcbcraft-*-macos-x86_64-cli.zip')
fi
collect macos-x86_64 "${mac_packages[@]}"
(cd nightly-assets && sha256sum -- * > "$prefix-SHA256SUMS.txt")

verified_at="$(date -u '+%Y-%m-%d %H:%M UTC')"
release_title="PCBcraft Nightly · ${verified_at%% *}"

{
    printf 'Desktop packages verified on %s. Built from commit `%s` on `main`.\n\n' "$verified_at" "$GITHUB_SHA"
    printf '[Nightly workflow run](%s/%s/actions/runs/%s)\n\n' "$GITHUB_SERVER_URL" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID"
    for asset in nightly-assets/*; do
        name="${asset##*/}"
        printf -- '- [%s](%s/%s/releases/download/nightly/%s)\n' "${name#"$prefix-"}" "$GITHUB_SERVER_URL" "$GITHUB_REPOSITORY" "$name"
    done
} > nightly-notes.md

if [[ "$release" == '{}' ]]; then
    target=(--verify-tag)
    if [[ -z "$tag_sha" ]]; then
        target=(--target "$GITHUB_SHA")
    fi
    gh release create nightly --repo "$GITHUB_REPOSITORY" "${target[@]}" --prerelease --latest=false \
        --title "$release_title" --notes-file nightly-notes.md nightly-assets/*
    report_publication "Published [PCBcraft Nightly]($release_url) for \`$GITHUB_SHA\`."
    exit 0
fi

# Keep the previous downloads intact until all replacement files are uploaded.
gh release upload nightly --repo "$GITHUB_REPOSITORY" nightly-assets/*
if [[ -z "$tag_sha" ]]; then
    gh api "$repo/git/refs" -f ref=refs/tags/nightly -f sha="$GITHUB_SHA" > /dev/null
elif [[ "$tag_sha" != "$GITHUB_SHA" ]]; then
    gh api --method PATCH "$repo/git/refs/tags/nightly" -f sha="$GITHUB_SHA" -F force=false > /dev/null
fi

gh release edit nightly --repo "$GITHUB_REPOSITORY" --draft=false --prerelease --latest=false \
    --title "$release_title" --notes-file nightly-notes.md
report_publication "Published [PCBcraft Nightly]($release_url) for \`$GITHUB_SHA\`."
# Remove only the job's older uploads after the new downloads are linked.
stale_assets="$(jq -r --arg prefix "$prefix-" '.assets[] | select(
    (.name | test("^pcbcraft-nightly-[0-9]+-[0-9]+-")) and
    (.name | startswith($prefix) | not)
) | .id' <<< "$release")"
while read -r asset_id; do
    if [[ -n "$asset_id" ]]; then
        gh api --method DELETE "$repo/releases/assets/$asset_id"
    fi
done <<< "$stale_assets"
