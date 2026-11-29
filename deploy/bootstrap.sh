#!/bin/sh
# Installs paseka for the current account in one command, without root (ADR-0114).
#   curl -fsSL https://raw.githubusercontent.com/pasekahq/ulei/main/deploy/bootstrap.sh | sh
#   deploy/bootstrap.sh [--tag TAG | --release-dir DIR] [--profile minimal|full] [--lang ru|en]
#     [--token-file FILE] [--owner-id ID] [--bot-name NAME] [--github URL] [--github-api URL]
#   deploy/bootstrap.sh --uninstall
# The release is the GitHub release TAG of pasekahq/ulei, by default the newest one the API lists,
# prereleases included: its archive must match its .sha256 line before it is unpacked into a
# temporary directory. --release-dir takes an unpacked release directory instead. install.sh
# --verify checks SHA256SUMS before anything is written, then install.sh installs the release.
# install.sh, the units and paseka.toml.in come from the directory of this script when it holds
# them (a checkout), else from the source archive of TAG. The base URLs are --github (or
# PASEKA_GITHUB, default https://github.com) and --github-api (or PASEKA_GITHUB_API, default
# https://api.github.com).
# It asks on /dev/tty for what no flag gives: the language first (its default from LANG), the bot
# token without echo, the owner's Telegram id and the bot name (Ботик for ru, Buzz for en); on a
# rerun Enter keeps the current token, id and name. Without a terminal it takes the current
# values and the language's defaults, and fails naming the flag of an answer it lacks.
# It writes paseka.toml from paseka.toml.in and the token file, both mode 0600, under
# ${XDG_CONFIG_HOME:-$HOME/.config}/paseka, and the brain directories and a SOUL.md in the
# language when none exists under ${XDG_STATE_HOME:-$HOME/.local/state}/paseka. A paseka.toml of
# other bytes is kept as paseka.toml.bak.<UTC time> before it is replaced. It then enables and
# starts the units of the profile with systemctl --user, restarts the enabled ones when a binary,
# a unit, paseka.toml or the token changed, disables those of another profile, and keeps what it
# enabled and the unit files and backup script install.sh installed new in bootstrap.record
# beside paseka.toml.
# A run that changes nothing calls no systemctl and says so. It never prints the token.
# --uninstall stops and disables the units of bootstrap.record, removes its files, the
# binaries the install record names and that record, and keeps paseka.toml, the token file and
# the state directory, naming them. A failure exits 1 (2 for usage) with one line naming the step.
set -eu

repo=pasekahq/ulei
asset=paseka-x86_64-unknown-linux-musl.tar.gz
nl="
"
minimal_units="paseka-engine.service paseka-inbox.service paseka-tg.service"
full_units="$minimal_units paseka-memory.service paseka-garden.service paseka-connectors.service
  paseka-hive-mcp.service paseka-uncertain.timer paseka-night.timer paseka-hive-watchdog.timer
  paseka-backup.timer"

fail() {
  echo "bootstrap.sh: $1: $(printf '%s' "$2" | tr '\n' ' ')" >&2
  exit 1
}

usage() {
  echo "usage: deploy/bootstrap.sh [--tag TAG | --release-dir DIR] [--profile minimal|full] [--lang ru|en]" >&2
  echo "         [--token-file FILE] [--owner-id ID] [--bot-name NAME] [--github URL] [--github-api URL]" >&2
  echo "       deploy/bootstrap.sh --uninstall" >&2
  exit 2
}

need() {
  command -v "$1" > /dev/null 2>&1 || fail tools "$1 is not installed (Ubuntu package $2)"
}

# Downloads $1 into the file $2, failing the step $3.
fetch() {
  reason=$(curl -fsSL --retry 2 -o "$2" "$1" 2>&1 < /dev/null) || fail "$3" "cannot fetch $1: $reason"
}

# Whether the words $2 hold the word $1.
has() {
  case " $(printf '%s' "$2" | tr '\n' ' ') " in
    *" $1 "*) return 0 ;;
  esac
  return 1
}

# The string value of the first line `$1 = "..."` of paseka.toml, empty without one.
current() {
  [ -f "$toml" ] || return 0
  sed -n "s/^$1 = \"\\(.*\\)\"\$/\\1/p" "$toml" | head -n 1
}

# Asks $1 on the terminal with the default $2 shown; sets $answer, the default on an empty line.
ask() {
  if [ -n "$2" ]; then printf '%s [%s]: ' "$1" "$2" > /dev/tty; else printf '%s: ' "$1" > /dev/tty; fi
  IFS= read -r answer < /dev/tty || answer=""
  [ -n "$answer" ] || answer=$2
}

# Asks $1 on the terminal without echo; sets $answer.
ask_secret() {
  printf '%s: ' "$1" > /dev/tty
  echo_off=1
  stty -echo < /dev/tty
  IFS= read -r answer < /dev/tty || answer=""
  stty echo < /dev/tty
  echo_off=""
  echo > /dev/tty
}

# Puts the file $1 at $2 with mode 0600 by a rename, unless $2 has its bytes; sets $wrote to 1
# when it wrote.
put() {
  wrote=0
  if [ -f "$2" ] && cmp -s "$1" "$2"; then
    chmod 0600 "$2" || fail write "cannot chmod $2"
    return 0
  fi
  reason=$( { cp "$1" "$2.new.$$" && chmod 0600 "$2.new.$$" && mv -f "$2.new.$$" "$2"; } 2>&1 ) || {
    rm -f "$2.new.$$"
    fail write "$reason"
  }
  wrote=1
}

# paseka.toml.in with its placeholders filled and the lines of the full profile kept or dropped.
render() {
  STATE=$statedir RUNTIME=$runtime/paseka RUNTIME_DIR=$runtime OWNER_ID=$owner BOT_NAME=$name \
    TOKEN_FILE=$tokenfile PROFILE=$profile awk '
    function fill(line, key, value,   at, out) {
      out = ""
      while ((at = index(line, key)) > 0) {
        out = out substr(line, 1, at - 1) value
        line = substr(line, at + length(key))
      }
      return out line
    }
    /^#full/ {
      if (ENVIRON["PROFILE"] != "full") next
      sub(/^#full ?/, "")
    }
    {
      n = split("STATE RUNTIME_DIR RUNTIME OWNER_ID TOKEN_FILE BOT_NAME", keys, " ")
      for (i = 1; i <= n; i++) $0 = fill($0, "@" keys[i] "@", ENVIRON[keys[i]])
      print
    }
  ' "$deploy/paseka.toml.in"
}

# Writes bootstrap.record: the profile, the units in $enabled and the files in $files.
save_record() {
  {
    echo "profile $profile"
    for unit in $enabled; do echo "enabled $unit"; done
    printf '%s' "$files" | while IFS= read -r file; do
      [ -z "$file" ] || echo "file $file"
    done
  } > "$work/record" || fail record "cannot write $work/record"
  put "$work/record" "$own"
}

# Reads bootstrap.record into $recorded_profile, $recorded (units) and $files (one per line): unit
# files and the backup script.
read_record() {
  recorded_profile="" recorded="" files=""
  [ -e "$own" ] || return 0
  { [ -f "$own" ] && [ -r "$own" ]; } || fail record "cannot read $own"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "profile minimal" | "profile full") recorded_profile=${line#profile } ;;
      "enabled paseka-"*.service | "enabled paseka-"*.timer)
        unit=${line#enabled }
        case "$unit" in
          *[!A-Za-z0-9._-]*) fail record "$own has a malformed line: $line" ;;
        esac
        recorded="$recorded${recorded:+ }$unit" ;;
      "file $unitdir/"?*)
        case "${line#file "$unitdir"/}" in
          */* | .*) fail record "$own has a malformed line: $line" ;;
        esac
        files="$files${line#file }$nl" ;;
      "file $bindir/paseka-backup") files="$files${line#file }$nl" ;;
      *) fail record "$own has a malformed line: $line" ;;
    esac
  done < "$own"
}

# Turns the terminal's echo back on after an interrupted secret prompt and removes $work.
cleanup() {
  if [ -n "$echo_off" ]; then stty echo < /dev/tty; fi
  rm -rf "$work"
}

# Prints the paths of the kept configuration, token and state that exist.
kept() {
  for path in "$toml" "$tokenfile" "$statedir"; do
    if [ -e "$path" ]; then echo "kept $path"; fi
  done
}

uninstall() {
  read_record
  if [ ! -e "$own" ] && [ ! -e "$record" ]; then
    echo "nothing to uninstall: neither $own nor $record exists"
    kept
    return 0
  fi
  need systemctl systemd
  if [ -n "$recorded" ]; then
    # shellcheck disable=SC2086 # unit names hold no space
    reason=$(systemctl --user disable --now $recorded 2>&1 < /dev/null) ||
      fail units "systemctl --user disable --now $recorded: $reason"
    echo "stopped and disabled $recorded"
  fi
  reloaded=0
  if [ -n "$files" ]; then
    printf '%s' "$files" > "$work/files"
    while IFS= read -r file; do
      if [ -e "$file" ] || [ -L "$file" ]; then
        rm -f "$file" || fail units "cannot remove $file"
        echo "removed $file"
      fi
    done < "$work/files"
    reloaded=1
  fi
  if [ -e "$record" ]; then
    { [ -f "$record" ] && [ -r "$record" ]; } || fail record "cannot read $record"
    grep '^sha256 ' "$record" > "$work/bins" || true
    while IFS= read -r line; do
      bin=${line##* }
      case "$bin" in
        paseka*) ;;
        *) fail record "$record names $bin, which is no paseka binary" ;;
      esac
      case "$bin" in
        *[!A-Za-z0-9._-]*) fail record "$record has a malformed line: $line" ;;
      esac
      if [ -e "$bindir/$bin" ]; then
        rm -f "$bindir/$bin" || fail binaries "cannot remove $bindir/$bin"
        echo "removed $bindir/$bin"
      fi
    done < "$work/bins"
    rm -f "$record" || fail record "cannot remove $record"
    echo "removed $record"
  fi
  if [ -e "$own" ]; then
    rm -f "$own" || fail record "cannot remove $own"
    echo "removed $own"
  fi
  if [ "$reloaded" -eq 1 ]; then
    reason=$(systemctl --user daemon-reload 2>&1 < /dev/null) || fail units "systemctl --user daemon-reload: $reason"
  fi
  kept
  echo "uninstalled: the kept files above hold the configuration, the bot token and the state"
}

# The whole run is one function, so a shell reading this script from a pipe runs nothing of a
# truncated download.
main() {
  tag="" release="" profile="" lang="" token_from="" owner="" name="" uninstall_mode=0
  github=${PASEKA_GITHUB:-https://github.com}
  api=${PASEKA_GITHUB_API:-https://api.github.com}
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --tag) [ "$#" -ge 2 ] || usage; tag=$2; shift 2 ;;
      --release-dir) [ "$#" -ge 2 ] || usage; release=$2; shift 2 ;;
      --profile) [ "$#" -ge 2 ] || usage; profile=$2; shift 2 ;;
      --lang) [ "$#" -ge 2 ] || usage; lang=$2; shift 2 ;;
      --token-file) [ "$#" -ge 2 ] || usage; token_from=$2; shift 2 ;;
      --owner-id) [ "$#" -ge 2 ] || usage; owner=$2; shift 2 ;;
      --bot-name) [ "$#" -ge 2 ] || usage; name=$2; shift 2 ;;
      --github) [ "$#" -ge 2 ] || usage; github=$2; shift 2 ;;
      --github-api) [ "$#" -ge 2 ] || usage; api=$2; shift 2 ;;
      --uninstall) uninstall_mode=1; shift ;;
      *) usage ;;
    esac
  done
  if [ -n "$tag" ] && [ -n "$release" ]; then usage; fi
  if [ "$uninstall_mode" -eq 1 ] &&
    [ -n "$tag$release$profile$lang$token_from$owner$name" ]; then usage; fi
  case "$profile" in
    "" | minimal | full) ;;
    *) usage ;;
  esac

  [ "$(id -u)" -ne 0 ] || fail account "run as the account that owns the deployment, not root"
  case "${HOME:-}" in
    /*) ;;
    *) fail account "HOME is not an absolute path" ;;
  esac
  case "${XDG_CONFIG_HOME:-}" in
    /*) config_home=$XDG_CONFIG_HOME ;;
    *) config_home=$HOME/.config ;;
  esac
  case "${XDG_STATE_HOME:-}" in
    /*) state_home=$XDG_STATE_HOME ;;
    *) state_home=$HOME/.local/state ;;
  esac
  confdir=$config_home/paseka
  statedir=$state_home/paseka
  toml=$confdir/paseka.toml
  tokenfile=$confdir/telegram.token
  own=$confdir/bootstrap.record
  bindir=$HOME/.local/bin
  record=$bindir/paseka-install.record
  unitdir=$config_home/systemd/user

  echo_off=""
  work=$(mktemp -d) || fail work "mktemp -d failed"
  trap cleanup EXIT
  trap 'exit 130' HUP INT TERM
  umask 077

  if [ "$uninstall_mode" -eq 1 ]; then
    uninstall
    exit 0
  fi

  case "${XDG_RUNTIME_DIR:-}" in
    /*) runtime=$XDG_RUNTIME_DIR ;;
    *) fail account "XDG_RUNTIME_DIR is not set: log in as the account (not su) so its user manager runs" ;;
  esac
  need sha256sum coreutils
  need tar tar
  need systemctl systemd

  if [ -z "$release" ]; then
    need curl curl
    if [ -z "$tag" ]; then
      fetch "$api/repos/$repo/releases?per_page=1" "$work/releases.json" release
      tag=$(tr ',{}' '[\n*]' < "$work/releases.json" |
        sed -n 's/^[[:space:]]*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)"[[:space:]]*$/\1/p' | head -n 1)
      [ -n "$tag" ] || fail release "$repo has no release yet; pass --release-dir DIR, an unpacked release directory such as the artifact paseka-x86_64-unknown-linux-musl of the latest green main"
    fi
    case "$tag" in
      "" | -* | *[!A-Za-z0-9._-]*) fail release "$tag is not a release tag" ;;
    esac
    mkdir "$work/download" "$work/release"
    base=$github/$repo/releases/download/$tag
    fetch "$base/$asset" "$work/download/$asset" download
    fetch "$base/$asset.sha256" "$work/download/$asset.sha256" download
    line=$(head -n 1 "$work/download/$asset.sha256")
    want=${line%% *}
    named=${line#"$want"}
    named=${named#" "}
    named=${named#[ *]}
    case "$want" in
      *[!0-9a-f]*) fail download "$asset.sha256 of $tag is not a sha256 line: $line" ;;
    esac
    [ "${#want}" -eq 64 ] || fail download "$asset.sha256 of $tag is not a sha256 line: $line"
    [ "$named" = "$asset" ] || fail download "$asset.sha256 of $tag names $named, not $asset"
    got=$(sha256sum < "$work/download/$asset" 2>&1) || fail download "$got"
    [ "${got%% *}" = "$want" ] || fail download "$asset of $tag does not match its .sha256; nothing was written"
    echo "checked $asset of $tag against its .sha256"
    reason=$(tar -xzf "$work/download/$asset" -C "$work/release" 2>&1) ||
      fail download "cannot unpack $asset: $reason"
    release=$work/release
  fi
  [ -d "$release" ] || fail release "$release is not a directory"

  here=$(dirname "$0")
  if [ -f "$here/install.sh" ] && [ -f "$here/paseka.toml.in" ] && [ -d "$here/systemd" ]; then
    deploy=$here
  elif [ -n "$tag" ]; then
    mkdir "$work/source"
    fetch "$github/$repo/archive/refs/tags/$tag.tar.gz" "$work/source.tar.gz" source
    reason=$(tar -xzf "$work/source.tar.gz" -C "$work/source" 2>&1) ||
      fail source "cannot unpack the source archive of $tag: $reason"
    set -- "$work/source"/*
    { [ "$#" -eq 1 ] && [ -f "$1/deploy/install.sh" ] && [ -f "$1/deploy/paseka.toml.in" ]; } ||
      fail source "the source archive of $tag holds no deploy/install.sh and deploy/paseka.toml.in"
    deploy=$1/deploy
  else
    fail source "with --release-dir, run deploy/bootstrap.sh of a checkout, whose deploy/install.sh installs the release"
  fi

  if ! verified=$(sh "$deploy/install.sh" --verify "$release" 2>&1 < /dev/null); then
    printf '%s\n' "$verified" >&2
    fail verify "deploy/install.sh --verify refused $release; nothing was written"
  fi
  printf '%s\n' "$verified"

  tty=0
  if (true < /dev/tty) 2> /dev/null; then tty=1; fi
  read_record
  if [ -z "$profile" ]; then profile=${recorded_profile:-minimal}; fi

  if [ -z "$lang" ]; then
    case "${LANG:-}" in
      ru*) lang=ru ;;
      *) lang=en ;;
    esac
    if [ "$tty" -eq 1 ]; then
      ask "Language / Язык (ru, en)" "$lang"
      lang=$answer
    fi
  fi
  case "$lang" in
    ru)
      default_name="Ботик"
      ask_token="Токен Telegram-бота от @BotFather"
      ask_keep=" (Enter оставит текущий)"
      ask_owner="Ваш id пользователя Telegram (цифры)"
      ask_name="Имя бота"
      soul="Ты личный ассистент владельца. Отвечай по-русски, если владелец не пишет на другом языке." ;;
    en)
      default_name="Buzz"
      ask_token="Telegram bot token from @BotFather"
      ask_keep=" (Enter keeps the current one)"
      ask_owner="Your Telegram user id (digits)"
      ask_name="Bot name"
      soul="You are the owner's personal assistant. Answer in English unless the owner writes in another language." ;;
    *) fail answers "the language must be ru or en, got $lang" ;;
  esac

  if [ -n "$token_from" ]; then
    { [ -f "$token_from" ] && [ -r "$token_from" ]; } || fail answers "cannot read the token file $token_from"
    token=$(head -n 1 "$token_from" | tr -d ' \t\r')
  elif [ "$tty" -eq 1 ]; then
    if [ -f "$tokenfile" ]; then
      ask_secret "$ask_token$ask_keep"
      token=$answer
      if [ -z "$token" ]; then token=$(head -n 1 "$tokenfile" | tr -d ' \t\r'); fi
    else
      ask_secret "$ask_token"
      token=$answer
    fi
  elif [ -f "$tokenfile" ]; then
    token=$(head -n 1 "$tokenfile" | tr -d ' \t\r')
  else
    fail answers "no terminal to ask for the bot token: pass --token-file FILE"
  fi
  bot_id=${token%%:*}
  bot_key=${token#*:}
  valid=1
  case "$token" in
    *:*) ;;
    *) valid=0 ;;
  esac
  case "$bot_id" in
    "" | *[!0-9]*) valid=0 ;;
  esac
  case "$bot_key" in
    "" | *[!A-Za-z0-9_-]*) valid=0 ;;
  esac
  [ "$valid" -eq 1 ] || fail answers "the bot token is not of the form <digits>:<letters, digits, _ or ->"

  if [ -z "$owner" ]; then
    owner=$(current owner_ids)
    if [ "$tty" -eq 1 ]; then
      ask "$ask_owner" "$owner"
      owner=$answer
    fi
    [ -n "$owner" ] || fail answers "no terminal to ask for the owner's Telegram id: pass --owner-id ID"
  fi
  case "$owner" in
    "" | 0* | *[!0-9]*) fail answers "the owner's Telegram id must be a positive integer, got $owner" ;;
  esac
  [ "${#owner}" -le 19 ] || fail answers "the owner's Telegram id must be a positive integer, got $owner"

  if [ -z "$name" ]; then
    name=$(current bot_name)
    name=${name:-$default_name}
    if [ "$tty" -eq 1 ]; then
      ask "$ask_name" "$name"
      name=$answer
    fi
  fi
  case "$name" in
    "" | *'"'* | *\\*) fail answers "the bot name must be a non-empty name without \" or \\, got $name" ;;
  esac
  if [ "$(printf '%s' "$name" | LC_ALL=C tr -d '[:cntrl:]')" != "$name" ] || [ "${#name}" -gt 64 ]; then
    fail answers "the bot name must be at most 64 bytes long, without control characters"
  fi

  reason=$(mkdir -p "$confdir" "$statedir/engine/brain/memories" "$statedir/engine/brain/skills" \
    "$statedir/inbox" "$statedir/telegram/attachments" 2>&1) || fail write "$reason"
  changed=0
  render > "$work/paseka.toml" || fail write "cannot fill $deploy/paseka.toml.in"
  backup=""
  if [ -f "$toml" ] && ! cmp -s "$work/paseka.toml" "$toml"; then
    stamp=$(date -u +%Y%m%dT%H%M%SZ) || fail write "date failed"
    backup=$toml.bak.$stamp
    n=1
    while [ -e "$backup" ]; do
      backup=$toml.bak.$stamp.$n
      n=$((n + 1))
    done
    reason=$(cp "$toml" "$backup" 2>&1 && chmod 0600 "$backup" 2>&1) || fail write "$reason"
  fi
  put "$work/paseka.toml" "$toml"
  config_changed=$wrote
  if [ "$wrote" -eq 1 ]; then
    changed=1
    if [ -n "$backup" ]; then echo "wrote $toml, the previous one kept as $backup"; else echo "wrote $toml"; fi
  else
    echo "unchanged $toml"
  fi
  printf '%s\n' "$token" > "$work/token"
  put "$work/token" "$tokenfile"
  token_changed=$wrote
  if [ "$wrote" -eq 1 ]; then changed=1; echo "wrote $tokenfile"; else echo "unchanged $tokenfile"; fi
  soulfile=$statedir/engine/brain/SOUL.md
  if [ ! -e "$soulfile" ]; then
    printf '%s\n' "$soul" > "$work/soul"
    put "$work/soul" "$soulfile"
    changed=1
    echo "wrote $soulfile"
  fi
  if [ ! -e "$statedir/inbox/ENABLED" ]; then
    reason=$(touch "$statedir/inbox/ENABLED" 2>&1) || fail write "$reason"
    changed=1
    echo "wrote $statedir/inbox/ENABLED"
  fi

  if ! sh "$deploy/install.sh" "$release" < /dev/null > "$work/install.out" 2> "$work/install.err"; then
    cat "$work/install.out"
    cat "$work/install.err" >&2
    fail install "deploy/install.sh failed on $release"
  fi
  # install.sh ends with the systemctl steps for an operator, which this script runs itself.
  sed '/^next, as this account:$/,$d' "$work/install.out"
  installed=0
  if grep -q -e '^installed ' -e '^replaced ' -e '^recorded ' "$work/install.out"; then installed=1; changed=1; fi
  units_changed=0
  if grep -q -e "^installed $unitdir/" -e "^replaced $unitdir/" "$work/install.out"; then units_changed=1; fi
  sed -n -e "s|^installed \\($unitdir/.*\\)\$|\\1|p" -e "s|^installed \\($bindir/paseka-backup\\)\$|\\1|p" \
    "$work/install.out" > "$work/new-files"
  while IFS= read -r file; do
    if ! printf '%s' "$files" | grep -Fqx -e "$file"; then files="$files$file$nl"; fi
  done < "$work/new-files"
  enabled=$recorded
  save_record

  units=$minimal_units
  if [ "$profile" = full ]; then units=$full_units; fi
  units=$(printf '%s' "$units" | tr -s ' \n' '  ')
  extra="" fresh="" again=""
  for unit in $recorded; do
    has "$unit" "$units" || extra="$extra${extra:+ }$unit"
  done
  for unit in $units; do
    if has "$unit" "$recorded"; then
      case "$unit" in
        *.service) again="$again${again:+ }$unit" ;;
      esac
    else
      fresh="$fresh${fresh:+ }$unit"
    fi
  done
  if [ "$changed" -eq 0 ] && [ -z "$extra" ] && [ -z "$fresh" ]; then
    echo "nothing changed: the release, paseka.toml, the token file and the units of profile $profile are as they were"
    exit 0
  fi
  calls=""
  if [ "$units_changed" -eq 1 ]; then
    reason=$(systemctl --user daemon-reload 2>&1 < /dev/null) || fail units "systemctl --user daemon-reload: $reason"
    calls="daemon-reload"
  fi
  if [ -n "$extra" ]; then
    # shellcheck disable=SC2086 # unit names hold no space
    reason=$(systemctl --user disable --now $extra 2>&1 < /dev/null) || fail units "systemctl --user disable --now $extra: $reason"
    calls="$calls${calls:+; }disabled and stopped $extra (not in profile $profile)"
  fi
  enabled=""
  for unit in $recorded; do
    if has "$unit" "$units"; then enabled="$enabled${enabled:+ }$unit"; fi
  done
  save_record
  if [ -n "$fresh" ]; then
    # shellcheck disable=SC2086 # unit names hold no space
    reason=$(systemctl --user enable --now $fresh 2>&1 < /dev/null) || fail units "systemctl --user enable --now $fresh: $reason"
    enabled="$enabled${enabled:+ }$fresh"
    save_record
    calls="$calls${calls:+; }enabled and started $fresh"
  fi
  if [ -n "$again" ] && { [ "$installed" -eq 1 ] || [ "$config_changed" -eq 1 ] || [ "$token_changed" -eq 1 ]; }; then
    # shellcheck disable=SC2086 # unit names hold no space
    reason=$(systemctl --user restart $again 2>&1 < /dev/null) || fail units "systemctl --user restart $again: $reason"
    calls="$calls${calls:+; }restarted $again"
  fi

  identity=$(sed -n 's/^identity //p' "$record" | head -n 1)
  echo "installed paseka $identity, profile $profile, bot $name for the owner id $owner"
  echo "systemctl --user: ${calls:-no call}"
  echo "config $toml and bot token $tokenfile (mode 0600); rename the bot with engine.bot_name there"
  if [ "$profile" = full ]; then
    echo "the connector runner, the night gardener, the hive tools and the hive watchdog need their own sections and files before they run (docs/paseka.example.toml, docs/runbooks)"
  fi
  echo "the engine reaches models through the qb gateway at $runtime/qb-gateway/gateway.sock and route main, which the root-side setup provides; check with $bindir/paseka status or paseka doctor"
}

main "$@"
