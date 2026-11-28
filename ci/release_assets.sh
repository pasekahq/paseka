#!/usr/bin/env bash
# The GitHub release assets of a release directory of ci/release.sh (ADR-0112).
#   ci/release_assets.sh RELEASE_DIR ASSETS_DIR
# ASSETS_DIR must not exist. It gets two files, as a release asset name holds no '/':
#   ulei-x86_64-unknown-linux-musl.tar.gz         SHA256SUMS and every file it lists, by its
#                                                 relative path with its mode, owner 0, the
#                                                 checkout's commit time, in byte order
#   ulei-x86_64-unknown-linux-musl.tar.gz.sha256  the sha256sum line of the archive
# Then it copies them into a fresh directory, as the download of docs/runbooks/mvp-pilot-cutover.md
# part 1.3 puts them, and runs that part's checks there: `sha256sum -c` of the archive's line, the
# archive unpacked into a fresh directory, `sha256sum -c SHA256SUMS` and `deploy/install.sh
# --verify` on it under an empty home. One notice names the assets and the checks; a failure is
# one error annotation naming the step and exit 1 (2 for usage), with ASSETS_DIR removed.
set -euo pipefail

ARCHIVE=ulei-x86_64-unknown-linux-musl.tar.gz
SUM=$ARCHIVE.sha256

[ "$#" -eq 2 ] || { echo "usage: ci/release_assets.sh RELEASE_DIR ASSETS_DIR" >&2; exit 2; }
release=$1
assets=$2
root=$(cd "$(dirname "$0")/.." && pwd -P)

annotate() {
  local level=$1 message=$2
  message=${message//'%'/'%25'}
  message=${message//$'\r'/}
  message=${message//$'\n'/'%0A'}
  echo "::$level title=release assets::$message"
}

work=""
made=0
cleanup() {
  if [ -n "$work" ]; then rm -rf "$work"; fi
  if [ "$made" -eq 1 ]; then rm -rf "$assets"; fi
}
trap cleanup EXIT

# One error annotation "release assets: <step>: <reason>" and exit 1.
fail() {
  annotate error "release assets: $1: ${2//$'\n'/ }"
  exit 1
}

[ ! -e "$assets" ] || fail assets "$assets exists; it must not"
[ -f "$release/SHA256SUMS" ] || fail archive "no SHA256SUMS in $release"
work=$(mktemp -d) || fail archive "mktemp failed"
epoch=$(git -C "$root" log -1 --format=%ct 2>&1) || fail archive "the commit time: $epoch"

# SHA256SUMS lines are "<sha256>  <path>"; the paths, SHA256SUMS itself among them, in byte order.
{
  echo SHA256SUMS
  sed -n 's/^[0-9a-f]\{64\} [ *]//p' "$release/SHA256SUMS"
} | LC_ALL=C sort -u > "$work/files"
listed=$(grep -c . "$release/SHA256SUMS") || listed=0
if [ "$(wc -l < "$work/files")" -ne "$((listed + 1))" ]; then
  fail archive "SHA256SUMS of $release has a line that is not '<sha256>  <path>' or a path twice"
fi
mkdir "$assets" || fail assets "cannot create $assets"
made=1
if ! reason=$( {
  tar --create --file - --directory "$release" --no-recursion --verbatim-files-from \
    --files-from "$work/files" --format=gnu --owner=0 --group=0 --numeric-owner \
    --mtime="@$epoch" | gzip -n -9 > "$assets/$ARCHIVE"
} 2>&1 ); then
  fail archive "$reason"
fi
(cd "$assets" && sha256sum "$ARCHIVE" > "$SUM") || fail archive "sha256sum of $ARCHIVE failed"

# The download of the runbook: the assets by name into one directory, the archive into another.
download=$work/download
unpacked=$work/release
reason=$(mkdir "$download" "$unpacked" "$work/home" 2>&1) || fail download "$reason"
reason=$(cp "$assets/$ARCHIVE" "$assets/$SUM" "$download/" 2>&1) || fail download "$reason"
checked=$(cd "$download" && sha256sum -c "$SUM" 2>&1) || fail download "sha256sum -c $SUM: $checked"
reason=$(tar -xzf "$download/$ARCHIVE" -C "$unpacked" 2>&1) || fail unpack "$reason"
sums=$(cd "$unpacked" && sha256sum -c SHA256SUMS 2>&1) || fail SHA256SUMS "sha256sum -c SHA256SUMS: $sums"
verified=$(HOME="$work/home" XDG_CONFIG_HOME="$work/home/.config" \
  sh "$root/deploy/install.sh" --verify "$unpacked" 2>&1) || fail verify "$verified"

annotate notice "$(cd "$assets" && stat -c '%n %s bytes' "$ARCHIVE" "$SUM")
$(cat "$assets/$SUM")
unpacked as the runbook's download does: $checked; sha256sum -c SHA256SUMS: $(grep -c ': OK$' <<< "$sums") files OK
$verified"
made=0
