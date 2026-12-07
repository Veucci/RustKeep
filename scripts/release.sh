#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
image="${IMAGE:-veucci/rustkeep}"
bump="${1:-patch}"

fail() {
    echo "release: $*" >&2
    exit 1
}

next_version() {
    local major minor patch
    IFS=. read -r major minor patch <<<"$1"
    case "$2" in
        patch) echo "$major.$minor.$((patch + 1))" ;;
        minor) echo "$major.$((minor + 1)).0" ;;
        major) echo "$((major + 1)).0.0" ;;
        *) fail "usage: scripts/release.sh [patch|minor|major]" ;;
    esac
}

[[ "$(git branch --show-current)" == master ]] || fail "switch to master first"
[[ -z "$(git status --porcelain)" ]] || fail "commit or stash your changes first"
git fetch --quiet --tags origin master
[[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/master)" ]] || fail "master is not in sync with origin/master"

current="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
version="$(next_version "$current" "$bump")"
tag="v$version"
git rev-parse --quiet --verify "refs/tags/$tag" >/dev/null && fail "tag $tag already exists"

echo "Releasing $current -> $version as $image"
sed -i "0,/^version = \".*\"/s//version = \"$version\"/" Cargo.toml web/Cargo.toml
cargo update --workspace --offline --quiet
(cd web && cargo update --workspace --offline --quiet)
git commit --quiet -am "chore: release $version"
git tag "$tag"

rollback() {
    echo "release: failed, undoing the release commit and tag" >&2
    git tag -d "$tag" >/dev/null
    git reset --quiet --hard HEAD~1
    exit 1
}
trap rollback ERR INT

sha="$(git rev-parse HEAD)"
short="$(git rev-parse --short=7 HEAD)"
docker build \
    --label "org.opencontainers.image.version=$version" \
    --label "org.opencontainers.image.revision=$sha" \
    --label "org.opencontainers.image.source=https://github.com/Veucci/RustKeep" \
    --label "org.opencontainers.image.created=$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    -t "$image:$version" -t "$image:sha-$short" -t "$image:latest" .
for t in "$version" "sha-$short" latest; do
    docker push "$image:$t"
done
trap - ERR INT

git push --quiet origin master "$tag"
echo "Released $image:$version (sha-$short, latest) from $tag"
