#!/bin/sh
# Releases the version in Cargo.toml: builds perch.app, tags and pushes, publishes a GitHub release
# with the zipped app, then points the Homebrew cask at it.
#   scripts/release.sh [notes.md]      TAP_DIR defaults to ../homebrew-tap
set -eu

cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tap=${TAP_DIR:-../homebrew-tap}
cask="$tap/Casks/perch.rb"
[ -f "$cask" ] || { echo "no cask at $cask" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "commit your changes first" >&2; exit 1; }

scripts/bundle.sh
zip="target/perch-$version.zip"
rm -f "$zip"
ditto -c -k --keepParent target/perch.app "$zip"
sha=$(shasum -a 256 "$zip" | cut -d' ' -f1)

git tag "v$version"
git push origin HEAD "v$version"
if [ $# -ge 1 ]; then
    gh release create "v$version" "$zip" --title "perch $version" --notes-file "$1"
else
    gh release create "v$version" "$zip" --title "perch $version" --generate-notes
fi

sed -i '' -e "s/^  version \".*\"/  version \"$version\"/" -e "s/^  sha256 \".*\"/  sha256 \"$sha\"/" "$cask"
git -C "$tap" commit -qam "perch $version"
git -C "$tap" push -q origin HEAD
echo "released perch $version"
