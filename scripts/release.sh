#!/usr/bin/env bash
# Party's release, as the release workflow runs it, and as it runs here (RELEASE.md):
#   release.sh check <version>             the version is a tag the changelog and Cargo agree on
#   release.sh notes <version>             the GitHub release's notes: the version's changes
#   release.sh package <version> <target>  Party built for a Rust target, archived in target/dist
#   release.sh publish <version> <dir>     the version's GitHub release, with the archives in dir
set -euo pipefail

cd "$(dirname "$0")/.."

die() {
  echo "$*" >&2
  exit 1
}

# cargo_version prints Party's version in Cargo.toml or Cargo.lock: the line after the package's
# name, where .changie.yaml writes it.
cargo_version() {
  sed -n '/^name = "party"$/{n;s/^version = "\(.*\)"$/\1/p;}' "$1"
}

# check makes sure a version can be released: a tag as v1.2.3 or v1.2.3-rc.1, which changie
# batched into its notes and merged into the changelog and Cargo's version.
check() {
  local version="$1"
  [[ "$version" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] ||
    die "'$version' is no version tag, as v1.2.3 or v1.2.3-rc.1"
  local prepare="run make release-prepare VERSION=$version, and commit what it changed"
  [ -f ".changes/$version.md" ] || die "the changelog has no notes for $version: $prepare"
  grep -q "^## $version " CHANGELOG.md || die "CHANGELOG.md has no $version: $prepare"
  local file found
  for file in Cargo.toml Cargo.lock; do
    found="$(cargo_version "$file")"
    [ "$found" = "${version#v}" ] || die "$file says Party is ${found:-unknown}, not ${version#v}: $prepare"
  done
}

# notes are the release's notes: the version's changes, without their heading, which the release's
# title says.
notes() {
  local version="$1"
  [ -f ".changes/$version.md" ] || die "the changelog has no notes for $version"
  tail -n +2 ".changes/$version.md" | sed '/./,$!d'
}

# package builds Party for a Rust target, as rustc names it, and archives the binary as the release
# names it: target/dist/party-<version>-<target>.tar.gz.
package() {
  local version="$1" target="$2"
  [ -n "$target" ] || die "no target: give a Rust target, as aarch64-apple-darwin"
  check "$version"
  rustup target add "$target"
  cargo build --release --locked --target "$target"
  mkdir -p target/dist
  local archive="target/dist/party-$version-$target.tar.gz"
  tar -czf "$archive" -C "target/$target/release" party
  echo "Packaged $archive"
}

# publish creates the version's GitHub release with the archives in a folder, their checksums, and
# the version's notes: a prerelease for a version as v1.2.3-rc.1. A release that a failed run
# already made gets its files and notes anew. It needs gh, signed in, or GH_TOKEN.
publish() {
  local version="$1" dir="$2"
  compgen -G "$dir/*.tar.gz" > /dev/null || die "no archives in '$dir'"
  (cd "$dir" && shasum -a 256 *.tar.gz > SHA256SUMS.txt)
  local notes prerelease=false
  notes="$(mktemp)"
  notes "$version" > "$notes"
  [[ "$version" == *-* ]] && prerelease=true
  if gh release view "$version" > /dev/null 2>&1; then
    gh release upload "$version" "$dir"/* --clobber
    gh release edit "$version" --notes-file "$notes" --prerelease="$prerelease"
  else
    gh release create "$version" "$dir"/* --verify-tag --title "Party ${version#v}" \
      --notes-file "$notes" --prerelease="$prerelease"
  fi
  rm -f "$notes"
}

case "${1:-}" in
  check) [ $# -eq 2 ] || die "usage: $0 check <version>"; check "$2" ;;
  notes) [ $# -eq 2 ] || die "usage: $0 notes <version>"; notes "$2" ;;
  package) [ $# -eq 3 ] || die "usage: $0 package <version> <target>"; package "$2" "$3" ;;
  publish) [ $# -eq 3 ] || die "usage: $0 publish <version> <dir>"; publish "$2" "$3" ;;
  *) die "usage: $0 check|notes|package|publish …" ;;
esac
