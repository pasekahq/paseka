#!/bin/sh
# Local backup of the account's paseka and qb state into a restic repository, and its restore
# (ADR-0115). deploy/install.sh installs it as $HOME/.local/bin/paseka-backup.
#   paseka-backup backup
#   paseka-backup restore TARGET [SNAPSHOT]
#   paseka-backup snapshots
# The values come from the KEY=VALUE lines of ${XDG_CONFIG_HOME:-$HOME/.config}/paseka/backup.env,
# each key at most once, and otherwise from these defaults:
#   PASEKA_BACKUP_REPOSITORY     $HOME/.local/share/paseka-backup/repo
#   PASEKA_BACKUP_PASSWORD_FILE  $HOME/.local/share/paseka-backup/password, made with mode 0600
#                                when the repository is initialised
#   PASEKA_BACKUP_PATHS          ${XDG_STATE_HOME:-$HOME/.local/state}/paseka
#                                ${XDG_CONFIG_HOME:-$HOME/.config}/paseka $HOME/.local/share/paseka
#   PASEKA_BACKUP_QB_DIR         $HOME/.config/qb, with the directories of the files its
#                                gateway.toml names
#   PASEKA_BACKUP_KEEP           --keep-daily 7 --keep-weekly 4
# backup copies every SQLite database under those paths with VACUUM INTO, each in one read
# transaction, to its own absolute path under the staging directory
# ${XDG_CACHE_HOME:-$HOME/.cache}/paseka-backup/staging, makes one restic snapshot of the paths
# without the live databases and of the staging directory, then forgets and prunes the snapshots
# by PASEKA_BACKUP_KEEP. It initialises the repository on first use; a path that does not exist is
# skipped with one line. restore restores SNAPSHOT (default latest) into TARGET, which must be
# absent or empty, moves each database copy to its own path under TARGET and checks it with
# PRAGMA integrity_check. snapshots lists the snapshots. A failure exits 1 (2 for usage) with one
# stderr line naming the step.
set -eu

MARKER=.paseka-backup-staging
# How long a copy waits for a writer's lock on a database in rollback journal mode.
TIMEOUT_MS=10000

fail() {
  echo "paseka-backup: $1: $(printf '%s' "$2" | tr '\n' ' ')" >&2
  exit 1
}

usage() {
  echo "usage: paseka-backup backup | restore TARGET [SNAPSHOT] | snapshots" >&2
  exit 2
}

# Whether $1 is an absolute path of only [A-Za-z0-9._/@+-], without a .. component.
is_path() {
  case "$1" in
    /*) ;;
    *) return 1 ;;
  esac
  case "$1" in
    *[!A-Za-z0-9._/@+-]* | */../* | */..) return 1 ;;
  esac
}

# Reads the env-file $env_file over the defaults.
read_env() {
  [ -e "$env_file" ] || return 0
  { [ -f "$env_file" ] && [ -r "$env_file" ]; } || fail env "cannot read $env_file"
  given=" "
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "" | "#"*) continue ;;
    esac
    key=${line%%=*}
    value=${line#*=}
    [ "$key" != "$line" ] || fail env "$env_file: not KEY=VALUE: $line"
    case "$given" in
      *" $key "*) fail env "$env_file: $key is given twice" ;;
    esac
    given="$given$key "
    case "$key" in
      PASEKA_BACKUP_REPOSITORY | PASEKA_BACKUP_PASSWORD_FILE | PASEKA_BACKUP_QB_DIR)
        is_path "$value" || fail env "$env_file: $key must be one absolute path of [A-Za-z0-9._/@+-], got $value" ;;
      PASEKA_BACKUP_PATHS)
        case "$value" in
          "" | *[!A-Za-z0-9._/@+\ -]*) fail env "$env_file: $key must be absolute paths separated by spaces, got $value" ;;
        esac
        for item in $value; do
          is_path "$item" || fail env "$env_file: $key must be absolute paths separated by spaces, got $item"
        done ;;
      PASEKA_BACKUP_KEEP)
        case "$value" in
          --keep-* ) ;;
          *) fail env "$env_file: $key must be restic forget --keep-* options, got $value" ;;
        esac
        case "$value" in
          *[!A-Za-z0-9\ -]*) fail env "$env_file: $key must be restic forget --keep-* options, got $value" ;;
        esac ;;
      *) fail env "$env_file: no key $key; the keys are PASEKA_BACKUP_REPOSITORY, PASEKA_BACKUP_PASSWORD_FILE, PASEKA_BACKUP_PATHS, PASEKA_BACKUP_QB_DIR and PASEKA_BACKUP_KEEP" ;;
    esac
    case "$key" in
      PASEKA_BACKUP_REPOSITORY) repository=$value ;;
      PASEKA_BACKUP_PASSWORD_FILE) password_file=$value ;;
      PASEKA_BACKUP_PATHS) paths=$value ;;
      PASEKA_BACKUP_QB_DIR) qb_dir=$value ;;
      PASEKA_BACKUP_KEEP) keep=$value ;;
    esac
  done < "$env_file"
}

# Adds the path $1, named by $2, to $sources: once, the home and its parents never, a path under
# one already there not again, and one holding paths already there in their place.
add() {
  [ "$1" != / ] || fail paths "$2 names /, which holds the home; name the directories to back up"
  case "$HOME/" in
    "$1"/*) fail paths "$2 names $1, which holds the home; name the directories to back up" ;;
  esac
  kept=""
  for have in $sources; do
    case "$1/" in
      "$have"/*) return 0 ;;
    esac
    case "$have/" in
      "$1"/*) continue ;;
    esac
    kept="$kept $have"
  done
  sources="$kept $1"
}

# The paths to back up into $sources: those of $paths, $qb_dir and the directories of the files
# its gateway.toml names (qb docs/config.md, "Gateway config"), each skipped with one line when it
# does not exist.
collect() {
  sources=""
  for path in $paths; do
    if [ -e "$path" ]; then add "$path" PASEKA_BACKUP_PATHS; else echo "skipped $path: it does not exist"; fi
  done
  if [ ! -e "$qb_dir" ]; then
    echo "skipped $qb_dir: it does not exist"
  else
    add "$qb_dir" PASEKA_BACKUP_QB_DIR
    gateway=$qb_dir/gateway.toml
    if [ -e "$gateway" ]; then
      named=$(awk '
        /^[ \t]*(qbd_bearer_file|spend_file|audit_file|credentials|file|token_file|grace_file)[ \t]*=/ {
          value = $0; sub(/^[^=]*=[ \t]*/, "", value); sub(/[ \t]*(#.*)?$/, "", value)
          if (value !~ /^"[^"]*"$/) { print "!" NR; next }
          gsub(/"/, "", value); print value
        }
      ' "$gateway" 2>&1) || fail qb "cannot read $gateway: $named"
      for file in $named; do
        case "$file" in
          !*) fail qb "$gateway line ${file#!}: the value is not one path in quotes" ;;
        esac
        is_path "$file" || fail qb "$gateway names $file, not an absolute path of [A-Za-z0-9._/@+-] in quotes"
        dir=${file%/*}
        dir=${dir:-/}
        if [ -e "$dir" ]; then add "$dir" "$gateway"; else echo "skipped $dir: it does not exist"; fi
      done
    fi
  fi
  [ -n "$sources" ] || fail paths "none of $paths $qb_dir exists"
  for own in "$repository" "$password_file" "$staging"; do
    for source in $sources; do
      case "$own/" in
        "$source"/*) fail paths "$own lies under $source, which is backed up" ;;
      esac
    done
  done
}

# Runs restic on the repository with the arguments after $1, the step a failure names; its
# messages go to stdout after a success.
run_restic() {
  step=$1
  shift
  if ! restic --repo "$repository" --password-file "$password_file" --cache-dir "$cache/restic" \
    "$@" 2> "$work/restic.err"; then
    fail "$step" "restic $1 failed: $(tail -n 3 "$work/restic.err")"
  fi
  cat "$work/restic.err"
}

# Initialises the repository, with a new key in $password_file, unless it holds a config.
init() {
  if [ -f "$repository/config" ]; then
    [ -f "$password_file" ] || fail init "$repository is a repository, but its key $password_file is missing"
    return 0
  fi
  if [ ! -e "$password_file" ]; then
    made="$password_file.new.$$"
    if ! reason=$( {
      mkdir -p "${password_file%/*}" && (umask 077 && od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$made") &&
        chmod 0600 "$made" && mv "$made" "$password_file"
    } 2>&1 ); then
      rm -f "$made"
      fail init "cannot write $password_file: $reason"
    fi
    echo "wrote the repository key $password_file"
  fi
  run_restic init init
  echo "initialised $repository"
}

# Copies every SQLite database under $sources into $staging and appends its restic excludes to
# $work/excludes.
stage() {
  : > "$work/excludes"
  for source in $sources; do
    find "$source" -type f -print > "$work/files" 2> "$work/find.err" ||
      fail database "find $source: $(tail -n 3 "$work/find.err")"
    while IFS= read -r file; do
      [ -r "$file" ] || continue
      [ "$(head -c 15 "$file" 2> /dev/null)" = "SQLite format 3" ] || continue
      copy=$staging$file
      quoted=$(printf '%s' "$copy" | sed "s/'/''/g")
      out=$( { mkdir -p "${copy%/*}" &&
        sqlite3 -init /dev/null -readonly -cmd ".timeout $TIMEOUT_MS" "$file" "VACUUM INTO '$quoted'" &&
        sqlite3 -init /dev/null "$copy" "PRAGMA journal_mode=DELETE" > /dev/null; } 2>&1) ||
        fail database "$file: $out"
      pattern=$(printf '%s' "$file" | sed 's/[][\\*?]/\\&/g')
      printf '%s\n' "$pattern" "$pattern-wal" "$pattern-shm" "$pattern-journal" >> "$work/excludes"
      echo "copied $file"
    done < "$work/files"
  done
}

backup() {
  for tool in restic sqlite3 flock; do
    command -v "$tool" > /dev/null || fail "$tool" "$tool is not on PATH ($PATH); install the Ubuntu package $tool (ADR-0115)"
  done
  reason=$(mkdir -p "$cache" 2>&1) || fail lock "$reason"
  (: > "$cache/lock") 2> /dev/null || fail lock "cannot write $cache/lock"
  exec 9> "$cache/lock"
  flock -n 9 || fail lock "another backup holds $cache/lock"
  collect
  init
  rm -rf "$staging"
  trap 'rm -rf "$work" "$staging"' EXIT
  reason=$(mkdir -p "$staging" 2>&1 && : > "$staging/$MARKER" 2>&1) || fail database "$reason"
  stage
  set --
  while IFS= read -r pattern; do
    set -- "$@" --exclude "$pattern"
  done < "$work/excludes"
  # $sources is unquoted on purpose: paths without spaces, one word each.
  # shellcheck disable=SC2086
  run_restic backup backup "$@" -- $sources "$staging"
  # shellcheck disable=SC2086
  run_restic retention forget --group-by host --prune $keep
  echo "backed up$sources into $repository"
}

# Moves each database copy under the staging directory restored into $1 to its own path there.
unstage() {
  find "$1" -type f -name "$MARKER" > "$work/markers" 2> "$work/find.err" ||
    fail restore "find $1: $(tail -n 3 "$work/find.err")"
  [ "$(wc -l < "$work/markers")" -eq 1 ] || fail restore "the snapshot holds not one staging directory ($(tr '\n' ' ' < "$work/markers"))"
  marker=$(cat "$work/markers")
  staged=${marker%/*}
  rm -f "$marker"
  find "$staged" -type f > "$work/copies" 2> "$work/find.err" ||
    fail restore "find $staged: $(tail -n 3 "$work/find.err")"
  while IFS= read -r copy; do
    file=$1${copy#"$staged"}
    reason=$(mkdir -p "${file%/*}" 2>&1 && mv -f "$copy" "$file" 2>&1) || fail restore "$reason"
    out=$(sqlite3 -init /dev/null -readonly "$file" "PRAGMA integrity_check" 2>&1) || fail check "$file: $out"
    [ "$out" = ok ] || fail check "$file: integrity_check: $out"
    echo "restored the database ${copy#"$staged"}: integrity_check ok"
  done < "$work/copies"
  rm -rf "$staged"
  parent=${staged%/*}
  while [ "$parent" != "$1" ] && rmdir "$parent" 2> /dev/null; do
    parent=${parent%/*}
  done
}

restore() {
  target=$1
  for tool in restic sqlite3; do
    command -v "$tool" > /dev/null || fail "$tool" "$tool is not on PATH ($PATH); install the Ubuntu package $tool (ADR-0115)"
  done
  case "$target" in
    /*) ;;
    *) target=$(pwd)/$target ;;
  esac
  if [ -e "$target" ]; then
    [ -d "$target" ] || fail restore "$target is not a directory"
    [ -z "$(ls -A "$target")" ] || fail restore "$target is not empty; restore into a fresh directory"
  fi
  [ -f "$repository/config" ] || fail restore "no repository at $repository"
  reason=$(mkdir -p "$cache" 2>&1) || fail restore "$reason"
  trap 'rm -rf "$work"' EXIT
  run_restic restore restore "$2" --target "$target" --verify
  unstage "$target"
  echo "restored snapshot $2 of $repository into $target"
}

case "${HOME:-}" in
  /*) ;;
  *) fail env "HOME is not an absolute path" ;;
esac
config=${XDG_CONFIG_HOME:-$HOME/.config}
env_file=$config/paseka/backup.env
repository=$HOME/.local/share/paseka-backup/repo
password_file=$HOME/.local/share/paseka-backup/password
paths="${XDG_STATE_HOME:-$HOME/.local/state}/paseka $config/paseka $HOME/.local/share/paseka"
qb_dir=$HOME/.config/qb
keep="--keep-daily 7 --keep-weekly 4"
cache=${XDG_CACHE_HOME:-$HOME/.cache}/paseka-backup
staging=$cache/staging

mode=${1:-}
case "$mode:$#" in
  backup:1 | snapshots:1) ;;
  restore:2) set -- "$2" latest ;;
  restore:3) shift ;;
  *) usage ;;
esac
read_env
work=$(mktemp -d) || fail env "mktemp failed"
trap 'rm -rf "$work"' EXIT
case "$mode" in
  backup) backup ;;
  restore) restore "$1" "$2" ;;
  snapshots)
    command -v restic > /dev/null || fail restic "restic is not on PATH ($PATH); install the Ubuntu package restic (ADR-0115)"
    [ -f "$repository/config" ] || fail snapshots "no repository at $repository"
    run_restic snapshots snapshots ;;
esac
