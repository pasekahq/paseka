#!/bin/sh
# Installs paseka for an account in one command (ADR-0114).
#   curl -fsSL https://raw.githubusercontent.com/pasekahq/ulei/main/deploy/bootstrap.sh | sh
#   deploy/bootstrap.sh [--tag TAG | --release-dir DIR] [--profile minimal|full] [--system-engine]
#     [--lang ru|en] [--token-file FILE] [--owner-id ID] [--bot-name NAME] [--github URL]
#     [--github-api URL]
#   deploy/bootstrap.sh --uninstall
# As root, for the account NAME (curl ... | sudo sh -s -- --user NAME):
#   deploy/bootstrap.sh --user NAME [--profile minimal|full|system] [--deny PATH]...
#     [--owner-full-access] [the account flags above but --system-engine]
#   deploy/bootstrap.sh --user NAME --uninstall
# The release is the GitHub release TAG of pasekahq/ulei, by default the newest one the API lists,
# prereleases included: its archive must match its .sha256 line before it is unpacked into a
# temporary directory. --release-dir takes an unpacked release directory instead. install.sh
# --verify checks SHA256SUMS before anything is written, then install.sh installs the release.
# install.sh, the units and paseka.toml.in come from the directory of this script when $0 names a
# readable file bootstrap.sh beside them (a checkout), else from the source archive of TAG. The
# base URLs are --github (or PASEKA_GITHUB, default https://github.com) and --github-api (or
# PASEKA_GITHUB_API, default https://api.github.com).
# It asks on /dev/tty for what no flag gives: the language first (its default from LANG), the bot
# token without echo, the owner's Telegram id and the bot name (Ботик for ru, Buzz for en); on a
# rerun Enter keeps the current token, id and name. Without a terminal it takes the current
# values and the language's defaults, and fails naming the flag of an answer it lacks.
# The account install writes paseka.toml from paseka.toml.in and the token file, both mode 0600,
# under ${XDG_CONFIG_HOME:-$HOME/.config}/paseka, and the brain directories and a SOUL.md in the
# language when none exists under ${XDG_STATE_HOME:-$HOME/.local/state}/paseka. A rerun keeps
# every section and key of the current paseka.toml, rewrites only the keys of the answers and adds
# the template's keys it lacks; a paseka.toml of other bytes is kept as paseka.toml.bak.<UTC time>
# before it is replaced. It then enables and starts the units of the profile with systemctl
# --user, restarts the enabled ones when a binary, a unit, paseka.toml or the token changed,
# disables those of another profile, and keeps the profile, what it enabled and the unit files,
# drop-ins and backup script it installed new in bootstrap.record beside paseka.toml.
# --system-engine, once root installed the engine's system unit, leaves the engine's user unit out
# and installs the user drop-ins of docs/runbooks/mvp-pilot-cutover.md part 6.3. A run that
# changes nothing calls no systemctl and says so. It never prints the token.
# As root, --user NAME creates the account with its home or takes an existing one, turns its linger
# on, starts user@<uid>.service and runs this account install as NAME in that manager, its answers
# as flags and the token in a file only NAME reads. --profile system first installs the engine's
# system unit, its qb proxy and its drop-ins through install.sh --system NAME with a parameter
# file of --deny (PASEKA_HOST_DENY) and --owner-full-access, runs the account install with
# --system-engine, then enables the system engine, or restarts it on a change. The root record
# /var/lib/paseka/bootstrap.NAME.record keeps the profile, whether it turned linger on and the
# system files it installed new; the copy bootstrap.NAME.sh beside it runs the account uninstall.
# --uninstall stops and disables the units of bootstrap.record, removes its unit files, drop-ins
# and backup script, the binaries the install record names and that record, and keeps
# paseka.toml, the token file and the state directory, naming them. As root it first disables and
# removes the system units of the root record, then runs that as NAME, turns linger off only when
# it turned it on, and keeps the account and its home. A failure exits 1 (2 for usage) with one
# line naming the step.
set -eu

repo=pasekahq/ulei
asset=paseka-x86_64-unknown-linux-musl.tar.gz
nl="
"
minimal_units="paseka-engine.service paseka-inbox.service paseka-tg.service"
full_units="$minimal_units paseka-memory.service paseka-garden.service paseka-connectors.service
  paseka-hive-mcp.service paseka-uncertain.timer paseka-night.timer paseka-hive-watchdog.timer
  paseka-backup.timer"
# The user units that reach the system engine's socket (runbook part 6.3).
client_units="paseka-inbox paseka-tg paseka-memory paseka-garden paseka-night paseka-uncertain"
asked="engine.bot_name engine.owner_session telegram.owner_ids telegram.token_file"
system_unit=/etc/systemd/system/paseka-engine.service
rootdir=/var/lib/paseka

fail() {
  echo "bootstrap.sh: $1: $(printf '%s' "$2" | tr '\n' ' ')" >&2
  exit 1
}

usage() {
  echo "usage: deploy/bootstrap.sh [--tag TAG | --release-dir DIR] [--profile minimal|full] [--system-engine]" >&2
  echo "         [--lang ru|en] [--token-file FILE] [--owner-id ID] [--bot-name NAME] [--github URL] [--github-api URL]" >&2
  echo "       deploy/bootstrap.sh --uninstall" >&2
  echo "  as root: deploy/bootstrap.sh --user NAME [--profile minimal|full|system] [--deny PATH]... [--owner-full-access]" >&2
  echo "         [the account flags but --system-engine]" >&2
  echo "       deploy/bootstrap.sh --user NAME --uninstall" >&2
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

# Puts the file $1 at $2 with mode $3 by a rename, unless $2 has its bytes; sets $wrote to 1 when
# it wrote.
put() {
  wrote=0
  if [ -f "$2" ] && cmp -s "$1" "$2"; then
    chmod "$3" "$2" || fail write "cannot chmod $2"
    return 0
  fi
  reason=$( { cp "$1" "$2.new.$$" && chmod "$3" "$2.new.$$" && mv -f "$2.new.$$" "$2"; } 2>&1 ) || {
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

# The current paseka.toml $2 with the lines of the keys in $asked taken from the filled template
# $1 and the template's keys it lacks added to their tables, every other line kept. Returns 1 with
# the reason in the file $3 when $2 writes a table of the template as a dotted key, an inline table
# or an array of tables, which a key added to that table would duplicate.
merge() {
  ASKED=$asked REFUSED=$3 awk '
    function trim(s) { sub(/^[ \t]+/, "", s); sub(/[ \t\r]+$/, "", s); return s }
    # The count of [ less ] in s outside strings and comments.
    function depth_of(s,   i, c, q, n) {
      n = 0
      q = ""
      for (i = 1; i <= length(s); i++) {
        c = substr(s, i, 1)
        if (q != "") {
          if (c == "\\" && q == "\"") i++
          else if (c == q) q = ""
          continue
        }
        if (c == "\"" || c == "\047") q = c
        else if (c == "#") break
        else if (c == "[") n++
        else if (c == "]") n--
      }
      return n
    }
    # The kind of the line s: cont (of a multi-line value), blank, comment, table, array, key or
    # other; a table or array sets cur, a key sets k and inline.
    function scan(s,   t, v, at) {
      if (ml != "") {
        if (index(s, ml)) ml = ""
        return "cont"
      }
      if (depth > 0) {
        depth += depth_of(s)
        return "cont"
      }
      t = trim(s)
      if (t == "") return "blank"
      if (substr(t, 1, 1) == "#") return "comment"
      if (substr(t, 1, 2) == "[[") {
        t = substr(t, 3)
        sub(/\]\].*$/, "", t)
        cur = trim(t)
        return "array"
      }
      if (substr(t, 1, 1) == "[") {
        t = substr(t, 2)
        sub(/\].*$/, "", t)
        cur = trim(t)
        return "table"
      }
      at = index(t, "=")
      if (at == 0) return "other"
      k = trim(substr(t, 1, at - 1))
      v = trim(substr(t, at + 1))
      if (substr(v, 1, 3) == "\"\"\"" || substr(v, 1, 3) == "\047\047\047") {
        if (!index(substr(v, 4), substr(v, 1, 3))) ml = substr(v, 1, 3)
      } else if (substr(v, 1, 1) == "[") depth = depth_of(v)
      inline = substr(v, 1, 1) == "{"
      return "key"
    }
    function add(s,   i, key) {
      for (i = 1; i <= count[s]; i++) {
        key = keys[s, i]
        if (!((s SUBSEP key) in have)) print line[s SUBSEP key]
      }
    }
    FNR == 1 {
      file++
      cur = ""
      ml = ""
      depth = 0
    }
    file == 1 {
      kind = scan($0)
      if (kind == "table" && !(cur in template)) {
        template[cur] = 1
        order[++tables] = cur
      } else if (kind == "key" && !((cur SUBSEP k) in line)) {
        line[cur SUBSEP k] = $0
        keys[cur, ++count[cur]] = k
      }
      next
    }
    file == 2 {
      kind = scan($0)
      if (kind == "table" || kind == "array") {
        seen[cur] = kind
        if (kind == "array" && (cur in template)) {
          bad = bad sep "[[" cur "]]"
          sep = ", "
        }
      } else if (kind == "key") {
        have[cur SUBSEP k] = 1
        full = cur == "" ? k : cur "." k
        if (cur == "" || inline || index(k, ".")) {
          for (s in template) {
            if (s != cur && (full == s || index(full, s ".") == 1)) {
              bad = bad sep full
              sep = ", "
              break
            }
          }
        }
      }
      if (kind != "blank" && kind != "comment") last[cur] = FNR
      next
    }
    bad != "" { next }
    {
      kind = scan($0)
      out = $0
      if (kind == "key" && index(" " ENVIRON["ASKED"] " ", " " cur "." k " ") && ((cur SUBSEP k) in line))
        out = line[cur SUBSEP k]
      print out
      if (FNR == last[cur] && (cur in template) && seen[cur] == "table") add(cur)
    }
    END {
      if (bad != "") {
        print "it writes " bad " as a dotted key, an inline table or an array of tables where the template writes a table; write them in that table" > ENVIRON["REFUSED"]
        exit 1
      }
      for (i = 1; i <= tables; i++) {
        if (!(order[i] in seen)) {
          print ""
          print "[" order[i] "]"
          add(order[i])
        }
      }
    }
  ' "$1" "$2" "$2"
}

# Writes bootstrap.record: the profile, the engine mode, the units in $enabled and the unit files,
# drop-ins and backup script in $files.
save_record() {
  {
    echo "profile $profile"
    if [ "$engine" = system ]; then echo "engine system"; fi
    for unit in $enabled; do echo "enabled $unit"; done
    printf '%s' "$files" | while IFS= read -r file; do
      [ -z "$file" ] || echo "file $file"
    done
  } > "$work/record" || fail record "cannot write $work/record"
  put "$work/record" "$own" 0600
}

# Reads bootstrap.record into $recorded_profile, $recorded_engine, $recorded (units) and $files
# (one per line).
read_record() {
  recorded_profile="" recorded_engine="" recorded="" files=""
  [ -e "$own" ] || return 0
  { [ -f "$own" ] && [ -r "$own" ]; } || fail record "cannot read $own"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "profile minimal" | "profile full") recorded_profile=${line#profile } ;;
      "engine system") recorded_engine=system ;;
      "enabled paseka-"*.service | "enabled paseka-"*.timer)
        unit=${line#enabled }
        case "$unit" in
          *[!A-Za-z0-9._-]*) fail record "$own has a malformed line: $line" ;;
        esac
        recorded="$recorded${recorded:+ }$unit" ;;
      "file $unitdir/"?*)
        case "${line#file "$unitdir"/}" in
          .* | */.* | */*/* | *[!A-Za-z0-9._/@-]*) fail record "$own has a malformed line: $line" ;;
          *.d/?*) ;;
          */*) fail record "$own has a malformed line: $line" ;;
        esac
        files="$files${line#file }$nl" ;;
      "file $bindir/paseka-backup") files="$files${line#file }$nl" ;;
      *) fail record "$own has a malformed line: $line" ;;
    esac
  done < "$own"
}

# Turns the terminal's echo back on after an interrupted secret prompt and removes $work and the
# account's copy $acct.
cleanup() {
  if [ -n "$echo_off" ]; then stty echo < /dev/tty; fi
  rm -rf "$work" ${acct:+"$acct"}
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
      dir=${file%/*}
      if [ "$dir" != "$unitdir" ] && [ "$dir" != "$bindir" ] && [ -d "$dir" ] && [ -z "$(ls -A "$dir")" ]; then
        rmdir "$dir" || fail units "cannot remove $dir"
        echo "removed $dir"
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

# Sets $release to the unpacked release: --release-dir, or the archive of $tag (by default the
# newest release) checked against its .sha256 line and unpacked into $work/release.
release_step() {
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
  release=$(cd "$release" && pwd) || fail release "cannot resolve $release"
}

# Sets $deploy to the absolute directory of install.sh, the units, paseka.toml.in and
# bootstrap.sh: this script's when $0 is a readable file bootstrap.sh beside them, else the
# source archive of $tag. A shell reading this script from a pipe has its own name in $0.
deploy_step() {
  here=""
  case "$0" in
    bootstrap.sh | */bootstrap.sh)
      if [ -f "$0" ] && [ -r "$0" ]; then here=$(dirname "$0"); fi ;;
  esac
  if [ -n "$here" ] && [ -f "$here/install.sh" ] && [ -f "$here/paseka.toml.in" ] && [ -d "$here/systemd" ]; then
    deploy=$(cd "$here" && pwd) || fail source "cannot resolve $here"
  elif [ -n "$tag" ]; then
    mkdir "$work/source"
    fetch "$github/$repo/archive/refs/tags/$tag.tar.gz" "$work/source.tar.gz" source
    reason=$(tar -xzf "$work/source.tar.gz" -C "$work/source" 2>&1) ||
      fail source "cannot unpack the source archive of $tag: $reason"
    set -- "$work/source"/*
    { [ "$#" -eq 1 ] && [ -f "$1/deploy/install.sh" ] && [ -f "$1/deploy/paseka.toml.in" ] &&
      [ -f "$1/deploy/bootstrap.sh" ]; } ||
      fail source "the source archive of $tag holds no deploy/install.sh, deploy/paseka.toml.in and deploy/bootstrap.sh"
    deploy=$1/deploy
  else
    fail source "with --release-dir, run deploy/bootstrap.sh of a checkout, whose deploy/install.sh installs the release"
  fi
}

# Sets $lang, $token, $owner and $name from the flags, the terminal, or the current $toml and
# $tokenfile, and checks them.
answers_step() {
  tty=0
  if (true < /dev/tty) 2> /dev/null; then tty=1; fi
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
}

# Puts the drop-in $1 at $2 (mode 0644), naming what it did; a new one joins $files.
dropin() {
  reason=$(mkdir -p "${2%/*}" 2>&1) || fail units "$reason"
  existed=0
  if [ -e "$2" ]; then existed=1; fi
  put "$1" "$2" 0644
  if [ "$wrote" -eq 0 ]; then
    echo "unchanged $2"
    return 0
  fi
  dropins_changed=1
  if [ "$existed" -eq 1 ]; then
    echo "replaced $2"
  else
    echo "installed $2"
    if ! printf '%s' "$files" | grep -Fqx -e "$2"; then files="$files$2$nl"; fi
  fi
}

# The install for the account running this script.
account_main() {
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

  echo_off="" acct=""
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

  release_step
  deploy_step

  if ! verified=$(sh "$deploy/install.sh" --verify "$release" 2>&1 < /dev/null); then
    printf '%s\n' "$verified" >&2
    fail verify "deploy/install.sh --verify refused $release; nothing was written"
  fi
  printf '%s\n' "$verified"

  read_record
  if [ -z "$profile" ]; then profile=${recorded_profile:-minimal}; fi
  engine=$recorded_engine
  if [ "$system_engine" -eq 1 ]; then engine=system; fi
  if [ "$engine" = system ] && [ ! -f "$system_unit" ]; then
    fail engine "the engine's system unit $system_unit is missing; root installs it with bootstrap.sh --user ACCOUNT --profile system"
  fi
  answers_step

  render > "$work/rendered" || fail config "cannot fill $deploy/paseka.toml.in"
  if [ -s "$toml" ]; then
    merge "$work/rendered" "$toml" "$work/refused" > "$work/paseka.toml" ||
      fail config "$toml: $(cat "$work/refused"); nothing was written"
  else
    cp "$work/rendered" "$work/paseka.toml" || fail config "cannot copy $work/rendered"
  fi
  reason=$(mkdir -p "$confdir" "$statedir/engine/brain/memories" "$statedir/engine/brain/skills" \
    "$statedir/inbox" "$statedir/telegram/attachments" 2>&1) || fail write "$reason"
  changed=0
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
  put "$work/paseka.toml" "$toml" 0600
  config_changed=$wrote
  if [ "$wrote" -eq 1 ]; then
    changed=1
    if [ -n "$backup" ]; then echo "wrote $toml, the previous one kept as $backup"; else echo "wrote $toml"; fi
  else
    echo "unchanged $toml"
  fi
  printf '%s\n' "$token" > "$work/token"
  put "$work/token" "$tokenfile" 0600
  token_changed=$wrote
  if [ "$wrote" -eq 1 ]; then changed=1; echo "wrote $tokenfile"; else echo "unchanged $tokenfile"; fi
  soulfile=$statedir/engine/brain/SOUL.md
  if [ ! -e "$soulfile" ]; then
    printf '%s\n' "$soul" > "$work/soul"
    put "$work/soul" "$soulfile" 0600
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
  dropins_changed=0
  if [ "$engine" = system ]; then
    dropin "$deploy/systemd/system/user-engine-off.conf" "$unitdir/paseka-engine.service.d/90-system-unit.conf"
    for unit in $client_units; do
      dropin "$deploy/systemd/system/client-no-userns.conf" "$unitdir/$unit.service.d/90-system-engine.conf"
    done
  fi
  if [ "$dropins_changed" -eq 1 ]; then installed=1; changed=1; units_changed=1; fi
  enabled=$recorded
  save_record

  units=$minimal_units
  if [ "$profile" = full ]; then units=$full_units; fi
  units=$(printf '%s' "$units" | tr -s ' \n' '  ')
  if [ "$engine" = system ]; then
    units=$(printf '%s' " $units " | sed 's/ paseka-engine\.service / /')
  fi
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
  if [ "$engine" = system ]; then
    echo "the engine runs from the system unit $system_unit, which root starts and restarts"
  fi
  echo "the engine reaches models through the qb gateway at $runtime/qb-gateway/gateway.sock and route main, which the root-side setup provides; check with $bindir/paseka status or paseka doctor"
}

# Runs $@ as $user in its user manager's environment, from /, with no terminal input.
as_account() {
  (
    cd / && exec runuser -u "$user" -- env -i HOME="$home" USER="$user" LOGNAME="$user" SHELL=/bin/sh \
      PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_RUNTIME_DIR="/run/user/$uid" "$@" < /dev/null
  )
}

# Reads the root record into $rprofile, $rlinger, $rdir and $rfiles (one per line).
read_root_record() {
  rprofile="" rlinger=0 rdir=0 rfiles=""
  [ -e "$rrecord" ] || return 0
  { [ -f "$rrecord" ] && [ -r "$rrecord" ]; } || fail record "cannot read $rrecord"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "profile minimal" | "profile full" | "profile system") rprofile=${line#profile } ;;
      "linger on") rlinger=1 ;;
      "dir $dropdir") rdir=1 ;;
      "file /etc/systemd/system/paseka-engine.service" | "file /etc/systemd/system/paseka-qb-proxy.socket" | \
        "file /etc/systemd/system/paseka-qb-proxy.service")
        rfiles="$rfiles${line#file }$nl" ;;
      "file $dropdir/"[0-9][0-9]-*.conf)
        case "${line#file "$dropdir"/}" in
          */* | *[!A-Za-z0-9._-]*) fail record "$rrecord has a malformed line: $line" ;;
        esac
        rfiles="$rfiles${line#file }$nl" ;;
      *) fail record "$rrecord has a malformed line: $line" ;;
    esac
  done < "$rrecord"
}

save_root_record() {
  {
    echo "profile $profile"
    if [ "$rlinger" -eq 1 ]; then echo "linger on"; fi
    if [ "$rdir" -eq 1 ]; then echo "dir $dropdir"; fi
    printf '%s' "$rfiles" | while IFS= read -r file; do
      [ -z "$file" ] || echo "file $file"
    done
  } > "$work/root.record" || fail record "cannot write $work/root.record"
  put "$work/root.record" "$rrecord" 0600
}

# Starts the account's user manager and checks its runtime directory.
manager() {
  reason=$(systemctl start "user@$uid.service" 2>&1 < /dev/null) ||
    fail manager "systemctl start user@$uid.service: $reason"
  [ -d "/run/user/$uid" ] || fail manager "user@$uid.service runs without /run/user/$uid"
}

root_uninstall() {
  if [ ! -e "$rrecord" ]; then
    echo "nothing to uninstall: no $rrecord"
    if [ -n "$home" ]; then echo "kept the account $user and its home $home"; fi
    return 0
  fi
  read_root_record
  [ -n "$home" ] || fail account "no account $user, which $rrecord names"
  { [ -f "$kept_script" ] && [ -r "$kept_script" ]; } || fail record "cannot read $kept_script"
  need systemctl systemd
  need runuser util-linux
  need loginctl systemd
  units=""
  printf '%s' "$rfiles" > "$work/root-files"
  while IFS= read -r file; do
    case "$file" in
      */paseka-engine.service | */paseka-qb-proxy.socket | */paseka-qb-proxy.service)
        if [ -e "$file" ]; then units="$units${units:+ }${file##*/}"; fi ;;
    esac
  done < "$work/root-files"
  if [ -n "$units" ]; then
    # shellcheck disable=SC2086 # unit names hold no space
    reason=$(systemctl disable --now $units 2>&1 < /dev/null) || fail system "systemctl disable --now $units: $reason"
    echo "stopped and disabled $units"
  fi
  removed=0
  while IFS= read -r file; do
    if [ -e "$file" ] || [ -L "$file" ]; then
      rm -f "$file" || fail system "cannot remove $file"
      echo "removed $file"
      removed=1
    fi
  done < "$work/root-files"
  if [ "$rdir" -eq 1 ] && [ -d "$dropdir" ]; then
    if [ -z "$(ls -A "$dropdir")" ]; then
      rmdir "$dropdir" || fail system "cannot remove $dropdir"
      echo "removed $dropdir"
    else
      echo "kept $dropdir: it holds files this script did not install"
    fi
  fi
  if [ "$removed" -eq 1 ]; then
    reason=$(systemctl daemon-reload 2>&1 < /dev/null) || fail system "systemctl daemon-reload: $reason"
  fi
  manager
  if ! as_account sh "$kept_script" --uninstall > "$work/account.out" 2> "$work/account.err"; then
    cat "$work/account.out"
    cat "$work/account.err" >&2
    exit 1
  fi
  cat "$work/account.out"
  if [ "$rlinger" -eq 1 ]; then
    reason=$(loginctl disable-linger "$user" 2>&1 < /dev/null) || fail linger "loginctl disable-linger $user: $reason"
    echo "turned linger off for $user"
  fi
  rm -f "$kept_script" "$rrecord" || fail record "cannot remove $rrecord"
  echo "removed $rrecord and $kept_script"
  if [ -z "$(ls -A "$rootdir")" ]; then
    rmdir "$rootdir" || fail record "cannot remove $rootdir"
  fi
  echo "kept the account $user and its home $home"
  echo "uninstalled for $user: the account, its home and its kept files above stay"
}

# The install for the account $user, run as root.
root_main() {
  case "$user" in
    "" | root | -* | [!a-z_]* | *[!a-z0-9_-]*)
      fail account "$user is not an account name: lower case letters, digits, _ and -, not root" ;;
  esac
  [ "${#user}" -le 32 ] || fail account "$user is longer than 32 characters"
  rrecord=$rootdir/bootstrap.$user.record
  kept_script=$rootdir/bootstrap.$user.sh
  dropdir=$system_unit.d
  home="" uid=""
  if entry=$(getent passwd "$user"); then
    uid=$(printf '%s\n' "$entry" | cut -d: -f3)
    home=$(printf '%s\n' "$entry" | cut -d: -f6)
    [ "$uid" != 0 ] || fail account "$user has uid 0; name the account that owns the deployment"
    case "$home" in
      /*) ;;
      *) fail account "the home $home of $user is not an absolute path" ;;
    esac
  fi

  echo_off="" acct=""
  work=$(mktemp -d) || fail work "mktemp -d failed"
  trap cleanup EXIT
  trap 'exit 130' HUP INT TERM
  umask 077

  if [ "$uninstall_mode" -eq 1 ]; then
    root_uninstall
    exit 0
  fi

  read_root_record
  if [ -z "$profile" ]; then profile=${rprofile:-minimal}; fi
  if [ "$rprofile" = system ] && [ "$profile" != system ]; then
    fail profile "$user runs the engine as a system unit (profile system); run --uninstall first to change the profile"
  fi
  if [ "$profile" != system ] && { [ -n "$deny" ] || [ "$full_access" -eq 1 ]; }; then usage; fi
  need sha256sum coreutils
  need tar tar
  need systemctl systemd
  need runuser util-linux
  need loginctl systemd
  need useradd passwd

  if [ "$profile" = system ] && [ -n "$home" ] && ! getent group "$user" > /dev/null; then
    fail account "profile system runs the engine with Group=$user, and $user has no group of that name"
  fi
  release_step
  deploy_step
  toml="" tokenfile=""
  if [ -n "$home" ]; then
    toml=$home/.config/paseka/paseka.toml
    tokenfile=$home/.config/paseka/telegram.token
  fi
  answers_step

  if [ -z "$home" ]; then
    reason=$(useradd --create-home --user-group --shell /bin/bash "$user" 2>&1 < /dev/null) ||
      fail account "useradd $user: $reason"
    entry=$(getent passwd "$user") || fail account "no account $user after useradd"
    uid=$(printf '%s\n' "$entry" | cut -d: -f3)
    home=$(printf '%s\n' "$entry" | cut -d: -f6)
    echo "created the account $user (uid $uid) with its home $home"
  else
    echo "took the account $user (uid $uid, home $home)"
  fi
  [ -d "$home" ] || fail account "the home $home of $user is not a directory"
  reason=$(mkdir -p "$rootdir" 2>&1 && chmod 0755 "$rootdir" 2>&1) || fail record "$reason"
  if [ -e "/var/lib/systemd/linger/$user" ]; then
    echo "linger of $user was on"
  else
    reason=$(loginctl enable-linger "$user" 2>&1 < /dev/null) || fail linger "loginctl enable-linger $user: $reason"
    rlinger=1
    echo "turned linger on for $user"
  fi
  save_root_record
  manager
  echo "user@$uid.service runs"
  put "$deploy/bootstrap.sh" "$kept_script" 0644

  # The account's copy of the release, the deploy files and the token: root never runs what the
  # account may change, and the account reads none of root's files.
  acct=$(mktemp -d) || fail work "mktemp -d failed"
  reason=$( {
    cp -R "$deploy" "$acct/deploy" && cp -R "$release" "$acct/release" &&
      printf '%s\n' "$token" > "$acct/token" && chown -R "$user:" "$acct"
  } 2>&1 ) || fail work "$reason"
  if ! verified=$(as_account sh "$acct/deploy/install.sh" --verify "$acct/release" 2>&1); then
    printf '%s\n' "$verified" >&2
    fail verify "deploy/install.sh --verify refused $release as $user"
  fi

  calls="" system_changed=0
  if [ "$profile" = system ]; then
    newdir=0
    if [ ! -e "$dropdir" ]; then newdir=1; fi
    {
      echo "# deploy/install.sh --system parameters of deploy/bootstrap.sh"
      if [ -n "$deny" ]; then echo "PASEKA_HOST_DENY=$deny"; fi
    } > "$work/params" || fail system "cannot write $work/params"
    set -- --params "$work/params"
    if [ "$full_access" -eq 1 ]; then set -- "$@" --owner-full-access; fi
    if ! (umask 022 && exec sh "$deploy/install.sh" --system "$user" "$@" < /dev/null > "$work/system.out" 2> "$work/system.err"); then
      cat "$work/system.out"
      cat "$work/system.err" >&2
      fail system "deploy/install.sh --system $user failed"
    fi
    # install.sh ends with the systemctl steps for an operator, which this script runs itself.
    sed '/^next, as root:$/,$d' "$work/system.out"
    if [ "$newdir" -eq 1 ] && [ -d "$dropdir" ]; then rdir=1; fi
    sed -n 's|^installed \(/etc/systemd/system/.*\)$|\1|p' "$work/system.out" > "$work/new-system"
    while IFS= read -r file; do
      if ! printf '%s' "$rfiles" | grep -Fqx -e "$file"; then rfiles="$rfiles$file$nl"; fi
    done < "$work/new-system"
    save_root_record
    if grep -q -e '^installed ' -e '^replaced ' "$work/system.out"; then
      system_changed=1
      reason=$(systemctl daemon-reload 2>&1 < /dev/null) || fail system "systemctl daemon-reload: $reason"
      calls="daemon-reload"
    fi
    set -- --profile minimal --system-engine
  else
    set -- --profile "$profile"
  fi

  if ! as_account sh "$acct/deploy/bootstrap.sh" --release-dir "$acct/release" --lang "$lang" \
    --token-file "$acct/token" --owner-id "$owner" --bot-name "$name" "$@" \
    > "$work/account.out" 2> "$work/account.err"; then
    cat "$work/account.out"
    cat "$work/account.err" >&2
    exit 1
  fi
  cat "$work/account.out"

  if [ "$profile" = system ]; then
    if ! systemctl is-enabled --quiet paseka-engine.service < /dev/null; then
      reason=$(systemctl enable --now paseka-engine.service 2>&1 < /dev/null) ||
        fail system "systemctl enable --now paseka-engine.service: $reason"
      calls="$calls${calls:+; }enabled and started paseka-engine.service"
    elif [ "$system_changed" -eq 1 ] || ! grep -q '^nothing changed: ' "$work/account.out"; then
      reason=$( { systemctl stop paseka-qb-proxy.service &&
        systemctl restart paseka-qb-proxy.socket paseka-engine.service; } 2>&1 < /dev/null) ||
        fail system "systemctl restart paseka-qb-proxy.socket paseka-engine.service: $reason"
      calls="$calls${calls:+; }restarted paseka-qb-proxy.socket paseka-engine.service"
    fi
  fi
  echo "installed for the account $user, profile $profile; systemctl as root: ${calls:-no call}"
}

# The whole run is one function, so a shell reading this script from a pipe runs nothing of a
# truncated download.
main() {
  tag="" release="" profile="" lang="" token_from="" owner="" name="" uninstall_mode=0
  user="" deny="" full_access=0 system_engine=0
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
      --user) [ "$#" -ge 2 ] || usage; user=$2; shift 2 ;;
      --deny) [ "$#" -ge 2 ] || usage; deny="$deny${deny:+ }$2"; shift 2 ;;
      --owner-full-access) full_access=1; shift ;;
      --system-engine) system_engine=1; shift ;;
      --uninstall) uninstall_mode=1; shift ;;
      *) usage ;;
    esac
  done
  if [ -n "$tag" ] && [ -n "$release" ]; then usage; fi
  if [ "$uninstall_mode" -eq 1 ] && [ -n "$tag$release$profile$lang$token_from$owner$name$deny" ]; then usage; fi
  if [ "$uninstall_mode" -eq 1 ] && [ "$full_access$system_engine" != 00 ]; then usage; fi
  case "$profile" in
    "" | minimal | full | system) ;;
    *) usage ;;
  esac

  if [ "$(id -u)" -eq 0 ]; then
    [ -n "$user" ] || fail account "as root, name the account that owns the deployment with --user NAME; nothing installs into root's home"
    [ "$system_engine" -eq 0 ] || usage
    root_main
    exit 0
  fi
  if [ -n "$user" ]; then
    fail account "--user $user needs root: run it as root (sudo), or run this script as the account itself without --user"
  fi
  if [ "$profile" = system ] || [ -n "$deny" ] || [ "$full_access" -eq 1 ]; then
    fail account "--profile system, --deny and --owner-full-access need root: run as root with --user NAME"
  fi
  account_main
}

main "$@"
