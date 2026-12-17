#!/usr/bin/env bash
# Keep /releases/latest/download/appcast.xml on the previous signed feed until
# every file in the new feed is available. Only the full release workflow publishes.
set -euo pipefail
cd "$1"
tag=$(cat tag.txt)
id=$(cat release.id)
[[ $tag =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $id =~ ^[0-9]+$ ]]
releases="repos/$GITHUB_REPOSITORY/releases"
sha256sum -c assets.sha256

check_draft() {
    gh api "$releases/$id" | jq -e --arg tag "$tag" --arg sha "$GITHUB_SHA" '
        select(.draft and (.prerelease | not) and .tag_name == $tag and .target_commitish == $sha)'
}

# A delayed retry must not supersede a newer signed feed. The first release
# starts from a public version with no Sparkle asset.
check_latest() {
    local digest
    digest=$(gh api "$releases/latest" --jq \
        '[.assets[] | select(.name == "appcast.xml") | .digest] | first // "0"')
    if [[ ${digest#sha256:} != "$(cat previous.sha256)" ]]; then
        echo "The latest appcast has changed since this build was signed." >&2
        exit 1
    fi
}

check_draft >/dev/null
check_latest
assets=()
while read -r _ file; do
    assets+=("$file")
done < assets.sha256
gh release upload "$tag" --repo "$GITHUB_REPOSITORY" --clobber "${assets[@]}"
check_draft | jq -r '.assets[] | select(.state == "uploaded") | "\(.digest)  \(.name)"' > uploaded.txt
while read -r hash file; do
    grep -Fxq "sha256:$hash  $file" uploaded.txt || { echo "Missing or mismatched $file" >&2; exit 1; }
done < assets.sha256
check_latest
gh api --method PATCH "$releases/$id" -F draft=false -f make_latest=true --jq .html_url
