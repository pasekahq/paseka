# Runbook: migrate an install from the old names `ulei` to `paseka`

A procedure run on a live host, never in CI. The owner, or an agent on the owner's behalf, runs it once on a host
whose install still runs under the old names (ADR-0113): binaries `ulei*`, config
`~/.config/ulei/ulei.toml`, state `~/.local/state/ulei`, units `ulei-*` and `ulei.slice`. The new
binaries read none of the old names, so the host moves in one window: stop the old units, copy
everything to the new names, install the new release, start it. The old binaries, units and
directories stay untouched until the owner confirms the new install (step 9); the one file edited
in place, the hive's config, is copied first. Until then step 8 returns to them, and it deletes
nothing.

Every step names its commands, what they must show and what to do on a failure. A step that fails
stops the run: record the command, its output and exit code, and go to step 8.

Placeholders. Fill them on the host only; never write a value into this repository.

| Placeholder | Meaning |
|---|---|
| `<PASEKA_USER>` | The account that runs the install, old and new. |
| `<RELEASE_DIR>` | The release directory of a release built from a tree that carries ADR-0113, checked as `docs/dev/runbooks/mvp-pilot-cutover.md` part 1.3 checks a release (`sha256sum -c SHA256SUMS`, `deploy/install.sh --verify`). |
| `<PASEKA_CHECKOUT>` | A checkout of the same commit as `<RELEASE_DIR>`. |
| `<WORK_DIR>` | A fresh directory of `<PASEKA_USER>` for the migration's lists and its rename script, readable by root. |
| `<HIVE_CONFIG>` | The hive's TOML config, when the host runs the hive; it lives outside the install's directories. |
| `<CONNECTORS_DIR>` | The old `connectors.dir`, when the host runs connectors. |
| `<MODEL_DIR>` | The old `garden.embedder.model_dir`, when the garden runs with the encoder engine. |
| `<HOST_SCRIPT_DIRS>` | The directories where the host keeps scripts, agent skills and other files of its own that call the install. |

Case (b) of `docs/dev/runbooks/mvp-pilot-cutover.md` part 6.1 is a host where the engine runs as a
system unit; its steps are marked "case (b)". A host with the root helper runs the steps marked
"priv".

## 1. Preconditions

As `<PASEKA_USER>`:

```sh
cd <WORK_DIR>
systemctl --user list-unit-files 'ulei*' --no-legend | tee user-units.txt
systemctl --user list-units 'ulei*' --all --no-legend | tee user-active.txt
systemctl --user list-unit-files 'ulei*' --state=enabled --no-legend | awk '{print $1}' | tee user-enabled.txt
ls -d ${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/ulei*.d 2>/dev/null | tee user-dropins.txt
ls -d ~/.config/ulei ~/.local/state/ulei ~/.local/share/ulei 2>/dev/null | tee old-dirs.txt
du -sc $(cat old-dirs.txt) | tail -1
df -h ~/.local/state
ls ~/.local/bin/ulei* ~/.local/bin/ulei-install.record
systemctl --user show-environment | grep ULEI_ ; ls ~/.config/environment.d 2>/dev/null
```

and as root:

```sh
systemctl list-unit-files 'ulei*' --no-legend | tee <WORK_DIR>/system-units.txt
ls /etc/systemd/system/ulei-engine.service.d 2>/dev/null | tee <WORK_DIR>/system-dropins.txt
ls -d /etc/ulei /var/log/ulei-priv /usr/local/lib/ulei 2>/dev/null | tee <WORK_DIR>/old-system-dirs.txt
du -sc $(cat <WORK_DIR>/old-system-dirs.txt) | tail -1; df -h /etc /var/log /usr/local
```

Pass:
- `<RELEASE_DIR>` passes its checks;
- the lists name the old units, and `user-enabled.txt` names what step 7 enables under the new names;
- free space on each file system is above the `du` total of the directories copied there;
- no `ULEI_` variable is set outside the files step 4 rewrites, or the owner knows where it comes from (section 10).

None of `~/.config/paseka`, `~/.local/state/paseka`, `~/.local/share/paseka`, `/etc/paseka`,
`/var/log/paseka-priv` or `/usr/local/lib/paseka` may exist yet. Fail: stop here; nothing has
changed.

## 2. Stop and disable the old units

As `<PASEKA_USER>`, the timers first, then the services and the slice:

```sh
systemctl --user disable --now ulei-night.timer ulei-uncertain.timer ulei-hive-watchdog.timer
systemctl --user disable --now ulei-connectors.service ulei-tg.service ulei-inbox.service \
  ulei-hive-mcp.service ulei-garden.service ulei-memory.service ulei-engine.service
systemctl --user stop ulei.slice
systemctl --user list-units 'ulei*' --state=active --no-legend
```

A unit the host never installed is reported as not loaded; that is not a failure. Case (b) and
priv, as root:

```sh
systemctl disable --now ulei-engine.service ulei-qb-proxy.socket ulei-qb-proxy.service
systemctl disable --now ulei-priv.service
systemctl list-units 'ulei*' --state=active --no-legend
```

Pass: both last commands print nothing. Fail: step 8.

## 3. Copy the directories to the new names

Copy, never move: the old directories are step 8's way back. As `<PASEKA_USER>`:

```sh
for d in ~/.config ~/.local/state ~/.local/share; do
  if [ -d "$d/ulei" ]; then cp -a "$d/ulei" "$d/paseka"; fi
done
u=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
for old in $(cat <WORK_DIR>/user-dropins.txt); do
  name=${old##*/}; cp -a "$old" "$u/paseka${name#ulei}"
done
```

The units' runtime directories `%t/ulei` and `%t/ulei-connectors` are not copied: the new units
make `%t/paseka` and `%t/paseka-connectors` at their start. When `<CONNECTORS_DIR>` or `<MODEL_DIR>`
lies inside a copied directory, the copy holds its new copy; otherwise both installs share it
(steps 5 and 6).

Root's directories, as root (priv and case (b)):

```sh
[ -d /etc/ulei ] && cp -a /etc/ulei /etc/paseka
[ -d /var/log/ulei-priv ] && cp -a /var/log/ulei-priv /var/log/paseka-priv
[ -d /usr/local/lib/ulei ] && install -d -o root -g root -m 0755 /usr/local/lib/paseka
d=/etc/systemd/system/ulei-engine.service.d
for f in $(cat <WORK_DIR>/system-dropins.txt); do
  case "$f" in 10-host.conf|20-home-allowlist.conf|30-secretary-health.conf|40-owner-full-access.conf) ;;
    *) install -d -m 0755 /etc/systemd/system/paseka-engine.service.d
       cp -a "$d/$f" /etc/systemd/system/paseka-engine.service.d/ ;;
  esac
done
```

The drop-ins 10 to 40 are not copied: step 6 writes them from the release. A drop-in of the
host's own, such as `50-local.conf`, is copied. `/usr/local/lib/paseka` gets the new helper in
step 6, not a copy of the old one.

Pass: `diff -r ~/.local/state/ulei ~/.local/state/paseka` and the same for each copied directory
print nothing. Fail: step 8.

## 4. Rename the config files and rewrite the old names in the copies

The rename script, written once, as `<PASEKA_USER>`. It rewrites only the names of the install:
the `ULEI_` prefix, the install's directories, socket paths and binaries, `ulei.toml`, the unit and
slice names, the weight file name and the hive's adapter. A path of something else that happens to
contain the word stays as it is.

```sh
cat > <WORK_DIR>/rename.sed <<'EOF'
s#\bULEI_#PASEKA_#g
s#/\.config/ulei/#/.config/paseka/#g
s#/\.local/state/ulei/#/.local/state/paseka/#g
s#/\.local/share/ulei/#/.local/share/paseka/#g
s#%\([SEt]\)/ulei#%\1/paseka#g
s#/run/user/\([^/ ]*\)/ulei\b#/run/user/\1/paseka#g
s#/etc/ulei/#/etc/paseka/#g
s#/run/ulei-\(priv\|qb-proxy\)\b#/run/paseka-\1#g
s#/var/log/ulei-priv#/var/log/paseka-priv#g
s#/usr/local/lib/ulei/ulei-priv#/usr/local/lib/paseka/paseka-priv#g
s#/usr/local/lib/ulei/#/usr/local/lib/paseka/#g
s#/bin/ulei\(-\(inbox\|engine\|web\|tg\|connectors\|memory\|hive-mcp\|garden-embed\|garden\|priv\|connector-test\)\)\?\b#/bin/paseka\1#g
s#\bulei\.toml\b#paseka.toml#g
s#\bulei\(-[a-z-]*\)\?\.\(service\|timer\|socket\|slice\)\b#paseka\1.\2#g
s#model\.ulei-infer#model.paseka-infer#g
s#^\(delivery *= *\)"ulei"#\1"paseka"#
/^\(StateDirectory\|RuntimeDirectory\|LogsDirectory\|CacheDirectory\|ConfigurationDirectory\)=/s#\bulei\b#paseka#g
EOF
```

The files it applies to, as `<PASEKA_USER>`:

```sh
c=~/.config/paseka
mv "$c/ulei.toml" "$c/paseka.toml"
u=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
files="$c/paseka.toml $(ls "$c"/*.env 2>/dev/null) $(ls "$u"/paseka*.d/*.conf 2>/dev/null)"
sed -i -f <WORK_DIR>/rename.sed $files
```

`hive-watchdog.env` keeps its name in `~/.config/paseka`. An env file that `paseka.toml` names
elsewhere (the web helper's, the speech to text key's) keeps its name and place; add it to
`files` when it names a `ULEI_` key or an old path. The hive's config, when the host runs the hive;
its copy `.pre-paseka` is step 8's way back:

```sh
cp -p <HIVE_CONFIG> <HIVE_CONFIG>.pre-paseka
sed -i -f <WORK_DIR>/rename.sed <HIVE_CONFIG>
```

Root's files, as root (case (b) and priv):

```sh
f=$(ls /etc/paseka/*.conf /etc/systemd/system/paseka-engine.service.d/*.conf 2>/dev/null)
[ -n "$f" ] && sed -i -f <WORK_DIR>/rename.sed $f
```

`/etc/paseka/engine-dropins.conf`, the parameter file of
`mvp-pilot-cutover.md` part 6.3, now names `PASEKA_HOST_DENY`, `PASEKA_SECRETARY_CHECKOUT`,
`PASEKA_SECRETARY_BRAIN`, `PASEKA_HEALTH_LOG` and `PASEKA_HEALTH_DATA`. The helper's policy
`/etc/paseka/priv.toml` is written again from the release in step 6.

Check that nothing old remains in the new copy:

```sh
old='ULEI_|ulei\.toml|/\.(config|local/state|local/share)/ulei/|%[SEt]/ulei|/run/user/[^/ ]*/ulei\b'
old="$old"'|/etc/ulei/|/run/ulei-|/var/log/ulei-|/usr/local/lib/ulei|bin/ulei\b'
old="$old"'|\bulei(-[a-z-]*)?\.(service|timer|socket|slice)\b|model\.ulei-infer|^delivery *= *"ulei"'
grep -n -E "$old" $files <HIVE_CONFIG>
grep -n -i ulei $files <HIVE_CONFIG>
```

(`<HIVE_CONFIG>` only with the hive), and as root the same lines on `$f`. Pass: the first grep
prints nothing: no name of the install is left. The second prints only lines that name something
outside the install, such as a directory of another project that happens to contain the word,
which the owner reads and accepts one by one. Fail: fix the line in the new copy by hand (the old
file is untouched) and run the check again.

The state directories are not rewritten. Their databases keep what they stored, including absolute
paths under `~/.local/state/ulei` in old journal and inbox rows (attachments, spilled tool results).
Those paths stay readable until step 9 removes the old directory, after which they name history.

## 5. Rename the weight file

Only when the garden runs with the encoder engine. The file's bytes keep their old magic and format
identifiers (ADR-0113 section 5), so only its name changes. As `<PASEKA_USER>`, with `<NEW_MODEL_DIR>`
the `garden.embedder.model_dir` of the new `paseka.toml`:

```sh
if [ "<NEW_MODEL_DIR>" = "<MODEL_DIR>" ]; then
  ln "<MODEL_DIR>/model.ulei-infer" "<MODEL_DIR>/model.paseka-infer"
else
  mv "<NEW_MODEL_DIR>/model.ulei-infer" "<NEW_MODEL_DIR>/model.paseka-infer"
fi
~/.local/bin/ulei-garden-embed verify "<MODEL_DIR>/model.ulei-infer"
```

A shared model directory gets a hard link, so the old install still finds its name and no space
is used. A copied one is renamed in the copy. The `verify` line prints `OK ... content sha256
<digest>`; step 6 compares the new helper's line on the new name with it.

## 6. Install the new release

As `<PASEKA_USER>`, from `<PASEKA_CHECKOUT>`:

```sh
sh deploy/install.sh <RELEASE_DIR>
~/.local/bin/paseka --version
~/.local/bin/paseka-garden-embed verify "<NEW_MODEL_DIR>/model.paseka-infer"  # with the garden's engine
```

The installer writes the `paseka*` binaries and `~/.local/bin/paseka-install.record`, the `paseka-*`
user units and the class slices with `paseka.slice`. It leaves every `ulei*` file in place. Expected:
`installed` lines and the `next` block, which step 7 follows. The `verify` line prints the same
content digest as step 5. With connectors, the test connector again under its new program name:

```sh
sh deploy/install.sh --connector test --dir <NEW_CONNECTORS_DIR> <RELEASE_DIR>
```

with `<NEW_CONNECTORS_DIR>` the `connectors.dir` of the new `paseka.toml`. Priv, as root, as
`mvp-pilot-cutover.md` part 5.2 does, then the host's own changes from the rewritten copy:

```sh
cp /etc/paseka/priv.toml <WORK_DIR>/priv.toml.copied
install -o root -g root -m 0755 <RELEASE_DIR>/paseka-priv /usr/local/lib/paseka/paseka-priv
sed -e 's/<PASEKA_USER>/<the account>/g; s/<PASEKA_UID>/<its uid>/g' deploy/priv/priv.example.toml \
  > /etc/paseka/priv.toml
diff <WORK_DIR>/priv.toml.copied /etc/paseka/priv.toml
install -o root -g root -m 0644 deploy/systemd/system/paseka-priv.service /etc/systemd/system/
```

The diff shows what the host had changed in its policy; carry it into `/etc/paseka/priv.toml` by
hand. Case (b), as root, with `--owner-full-access` only when `system-dropins.txt` names
`40-owner-full-access.conf`:

```sh
deploy/install.sh --system <PASEKA_USER> --params /etc/paseka/engine-dropins.conf [--owner-full-access]
systemd-analyze verify /etc/systemd/system/paseka-engine.service /etc/systemd/system/paseka-qb-proxy.service
```

Expected: one `installed` line per unit and drop-in, `skipped` for a drop-in whose parameters the
file leaves out as the old one did, and no output from `verify`. The user units' drop-ins of
part 6.3 (`90-system-unit.conf`, `90-system-engine.conf`) came with step 3's copies. Fail: step 8.

## 7. Start and verify

As `<PASEKA_USER>`, enable under the new names what `user-enabled.txt` names:

```sh
systemctl --user daemon-reload
systemctl --user enable --now $(sed 's/^ulei/paseka/' <WORK_DIR>/user-enabled.txt)
```

Case (b) and priv, as root:

```sh
systemctl daemon-reload
systemctl enable --now paseka-engine.service  # case (b); it starts paseka-qb-proxy.socket
systemctl enable --now paseka-priv.service     # priv
```

Then as `<PASEKA_USER>`:

```sh
~/.local/bin/paseka status; echo "exit $?"
systemctl --user list-units 'paseka*' --all --no-legend
systemctl --user --failed --no-legend
systemctl --user list-units 'ulei*' --state=active --no-legend
/usr/local/lib/paseka/paseka-priv list   # priv
```

In Telegram, to the owner bot: `Reply with the word: migrated`.

Pass:
- `paseka status` prints the lines of `docs/dev/runbooks/engine-live-smoke.md` step 7 and `exit 0`;
- every enabled unit is `active` (a timer `active (waiting)`, a oneshot `inactive` after its success);
- `--failed` and the `ulei*` line print nothing, and `paseka-priv list` lists the policy's calls;
- the bot answers `migrated`, and the engine's journal shows the turn: `journalctl --user -u paseka-engine -n 20`, or in case (b) `journalctl -u paseka-engine -n 20` as root.

With the garden's engine, `paseka status` reads the garden's `dense` up. Fail: step 8.

## 8. Rollback

From any step, as long as step 9 has not run. It deletes nothing. As `<PASEKA_USER>`:

```sh
systemctl --user disable --now paseka-night.timer paseka-uncertain.timer paseka-hive-watchdog.timer
systemctl --user disable --now paseka-connectors.service paseka-tg.service paseka-inbox.service \
  paseka-hive-mcp.service paseka-garden.service paseka-memory.service paseka-engine.service
systemctl --user stop paseka.slice
cp -p <HIVE_CONFIG> <HIVE_CONFIG>.paseka && cp -p <HIVE_CONFIG>.pre-paseka <HIVE_CONFIG>  # with the hive
```

Case (b) and priv, as root:

```sh
systemctl disable --now paseka-engine.service paseka-qb-proxy.socket paseka-qb-proxy.service
systemctl disable --now paseka-priv.service
systemctl enable --now ulei-engine.service   # case (b)
systemctl enable --now ulei-priv.service     # priv
```

Then as `<PASEKA_USER>`, on the old binaries, units and directories, which no step changed:

```sh
systemctl --user daemon-reload
systemctl --user enable --now $(cat <WORK_DIR>/user-enabled.txt)
~/.local/bin/ulei status; echo "exit $?"
systemctl --user list-units 'paseka*' --state=active --no-legend
```

Pass: `ulei status` prints its lines and `exit 0`, the old enabled units are `active`, the last line
prints nothing, and the owner bot answers. What the new units wrote after step 7 stays in the new
directories and is not merged back. The new binaries and units stay in place. Before another
attempt the owner removes the new copies of step 3, since step 1 requires that they do not exist:
`~/.config/paseka`, `~/.local/state/paseka`, `~/.local/share/paseka`, the copied `paseka*.d`
drop-in directories, and as root `/etc/paseka`, `/var/log/paseka-priv` and
`/etc/systemd/system/paseka-engine.service.d`.

## 9. Remove the old copies

Only after the owner confirms in writing that the new install works, and never in the same window
as step 7. It deletes, as `<PASEKA_USER>`:

- `~/.config/ulei`, `~/.local/state/ulei`, `~/.local/share/ulei`;
- the old user units `~/.config/systemd/user/ulei*.service`, `ulei*.timer`, `ulei.slice` and the old
  drop-in directories of `user-dropins.txt`;
- the old binaries `~/.local/bin/ulei`, `ulei-inbox`, `ulei-engine`, `ulei-web`, `ulei-tg`,
  `ulei-connectors`, `ulei-memory`, `ulei-hive-mcp`, `ulei-garden`, `ulei-garden-embed` and the
  record `~/.local/bin/ulei-install.record`;
- `<MODEL_DIR>/model.ulei-infer` when step 5 made a hard link, and the old test connector
  `<CONNECTORS_DIR>/test` when the connectors directory was shared;
- `<HIVE_CONFIG>.pre-paseka`.

```sh
u=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
rm -rf ~/.config/ulei ~/.local/state/ulei ~/.local/share/ulei $(cat <WORK_DIR>/user-dropins.txt)
rm -f "$u"/ulei*.service "$u"/ulei*.timer "$u"/ulei.slice
for b in ulei ulei-inbox ulei-engine ulei-web ulei-tg ulei-connectors ulei-memory ulei-hive-mcp \
  ulei-garden ulei-garden-embed ulei-install.record; do rm -f ~/.local/bin/$b; done
systemctl --user daemon-reload
```

and as root:

- the old system units `/etc/systemd/system/ulei-engine.service` with `ulei-engine.service.d/`,
  `ulei-qb-proxy.socket`, `ulei-qb-proxy.service`, `ulei-priv.service`;
- `/etc/ulei`, `/var/log/ulei-priv`, `/usr/local/lib/ulei`.

```sh
s=/etc/systemd/system
rm -rf $s/ulei-engine.service.d /etc/ulei /var/log/ulei-priv /usr/local/lib/ulei
rm -f $s/ulei-engine.service $s/ulei-qb-proxy.socket $s/ulei-qb-proxy.service $s/ulei-priv.service
systemctl daemon-reload
```

Check: `ls -d ~/.config/ulei ~/.local/state/ulei /etc/ulei 2>&1` names each as missing, and
`paseka status` still prints `exit 0`.

## 10. Outside this repository

The host holds files of its own that name the old install. Update them in the same window as
step 7, and restore them in step 8:

- scripts, timers and cron lines of the account or of root that call `ulei`, `ulei-*` binaries,
  `ulei-*` units or read `~/.config/ulei` or `~/.local/state/ulei`;
- the agent's skills and prompts that name `ulei status`, `/usr/local/lib/ulei/ulei-priv run` or a
  `ulei-*` unit, among them the skills directory and soul file `paseka.toml` names;
- backup jobs and monitoring that list the old directories, units or journal identifiers;
- a `ULEI_*` variable in the account's environment (`environment.d`, shell profile);
- an MCP connector server of the host's own that serves `ulei_pull`: it serves `paseka_pull` now.

Find them, as `<PASEKA_USER>` and as root:

```sh
grep -rIl -E 'ulei(-[a-z]+|\.toml|_pull)|ULEI_|/ulei/|bin/ulei\b' <HOST_SCRIPT_DIRS>
crontab -l | grep -n ulei
```
