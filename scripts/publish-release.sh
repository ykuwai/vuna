#!/usr/bin/env bash
# Publishes what `release.yml` packed (packed/vuna-{win,osx,linux}/) as two GitHub releases:
#
# - v<version>, the one people see: an installer for each system and nothing else.
# - updates-v<version>: what installed copies download to update themselves. Velopack's client
#   reads the feeds (releases.<channel>.json) of all of the repository's newest releases, so they
#   need not be on the one people see. It ignores prereleases, so this is an ordinary release,
#   only never the "latest". The previous version's is deleted once this one is out.
#
# Usage: scripts/publish-release.sh <version> <commit> <folder with the three packages>
# Needs gh (GH_TOKEN, GH_REPO) and jq.
set -euo pipefail

version=$1 commit=$2 packed=$3
tag=v$version
updates=updates-$tag

installers=(
    "$packed/vuna-win/vuna-win-Setup.exe"
    "$packed/vuna-osx/vuna-osx-Setup.pkg"
    "$packed/vuna-linux/vuna-linux-Setup.deb"
    "$packed/vuna-linux/vuna.AppImage"
)

# The feeds, with this version's packages alone: vpk also lists the earlier ones it was given to
# make the deltas from.
feed=$(mktemp -d)
files=()
for channel in win osx linux; do
    json=$feed/releases.$channel.json
    jq -c --arg v "$version" '.Assets |= map(select(.Version == $v))' \
        "$packed/vuna-$channel/releases.$channel.json" > "$json"
    names=$(jq -r '.Assets[].FileName' "$json")
    if ! jq -e 'any(.Assets[]; .Type == "Full")' "$json" > /dev/null; then
        echo "No package of $version for $channel" >&2
        exit 1
    fi
    files+=("$json")
    while read -r name; do files+=("$packed/vuna-$channel/$name"); done <<< "$names"
done
for file in "${installers[@]}" "${files[@]}"; do
    [ -f "$file" ] || { echo "$file is missing" >&2; exit 1; }
done

# Drafts that an earlier, failed run left behind.
gh api "repos/$GH_REPO/releases?per_page=100" \
    --jq ".[] | select(.draft and (.tag_name == \"$tag\" or .tag_name == \"$updates\")) | .id" |
    while read -r id; do gh api -X DELETE "repos/$GH_REPO/releases/$id"; done

# Both are drafts, which nobody sees, until every file is up.
gh release create "$updates" --draft --latest=false --target "$commit" \
    --title "Update files for vuna $version" \
    --notes "vuna downloads these itself to stay up to date. To install vuna, use the [latest release](https://github.com/$GH_REPO/releases/latest)." \
    "${files[@]}"
gh release create "$tag" --draft --target "$commit" \
    --title "vuna $version" --notes-file "docs/releases/$version.md" "${installers[@]}"
gh release edit "$updates" --draft=false --latest=false
gh release edit "$tag" --draft=false --latest

gh api "repos/$GH_REPO/releases?per_page=100" \
    --jq ".[] | select(.draft == false and (.tag_name | startswith(\"updates-v\")) and .tag_name != \"$updates\") | .tag_name" |
    while read -r old; do gh release delete "$old" --yes --cleanup-tag; done
