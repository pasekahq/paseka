# The web dashboard (`paseka-api`)

`paseka-api.service` serves the dashboard on `api.listen`, loopback `127.0.0.1:8760` by default
(ADR-0130). Sign in with a one-time link, valid ten minutes, printed by the account that runs it:

```sh
systemctl --user enable --now paseka-api.service
paseka-api login          # prints http://127.0.0.1:8760/#/login/<token>
```

From another machine, open an SSH tunnel first (`ssh -L 8760:127.0.0.1:8760 <server>`) and open
the link there. A public address is the owner's choice: a reverse proxy with TLS in front and
`api.url` set to its address, which the link then uses. The session cookie lasts 30 days.

## Home and the tabs

Home (ADR-0130 section 8) shows what the assistant is doing from the hive: the agents' board, what
waits for you, your goals and "next", the plugins' and your own reminder series. The board opens
from a cache at once and refreshes behind; a card's title opens the card, read only: what
it waits for, its rounds with each run, the gate and the judge's verdict, the steers and its
report. Every plugin that is on adds a tab drawn from its view
spec ([product plugins](plugins.md), for example nutrition with calories, protein, fat and carbs).
The core prompts are edited in Settings → "Assistant settings", behind the warning: they are kept
in a store with the history of versions, the web edits them, and the assistant can only propose a
change (ADR-0138).

## Settings

Every setting lives in Settings (ADR-0130 section 10): General (look, time, goal nudges, server,
session), Plugins (each plugin's switch and, on its own page, its settings), Connectors, Models and
subscriptions, and Assistant settings (the prompts of the core and the plugins, behind the warning).
A plugin's tab has a gear "Settings" that leads to its page; the search field at the top finds
any setting, general or of a plugin, and a plugin setting found there can be saved in place.

Connectors (ADR-0159 section 6, ADR-0160 section 6) lists every connector of the registry in the
host's order with what it gives and the state its live check found: connected with the check's
line, not connected with the `/secret <NAME>` to send the bot, or failing with what to do and the
check's line. A connector whose entry has a guide (github, cloudflare) shows its numbered steps with the pages
they open above the `/secret` line or what to do, while it is not connected or failing. The checks run on every visit and on "Check again" and may take up to half a minute.
A plugin package of class `connector` (garmin) is not on Functions or in Settings → Plugins: its
switch and its own settings are on its page, Settings → Connectors → its name.

A plugin that takes standard data types (Sport and movement takes steps and workouts) has a block
"Sources" at the top of its tab and of its settings page: one line per installed connector package
that gives one of those types, with the same state words as Connectors, or "Off" while its switch is
off. "Connect" opens the connector's page; "Disconnect" asks first, then turns the package off and
keeps its key in the stash.

General → "Time" shows the zone and the day start (read-only, from `paseka.toml`), the quiet window
and the evening summary's time. The block "Goal nudges" (ADR-0143 section 4) says how the assistant
blends what is still missing for the owner's goals into its replies: on or off, how often, which
plugins with goals it never nudges about (one checkbox per plugin that is on), the lone evening
message, and under "More" the limits N a day and M hours apart (empty means by how often). The
nudge line has no tone setting: it speaks in the assistant's usual voice. Every value is saved as soon as it is changed; the plugin host checks
it and refuses what is out of range. Goals themselves stay in each plugin's settings.

## Models and subscriptions

Settings → "Models and subscriptions" (ADR-0130 section 9) shows which model and effort each qb
route runs, on which ladder step, and the logins by name with their state and limits; key values
and credential files are never shown. It needs `qb.socket` in `paseka.toml` (the engine's key).
For the logins' state and windows, give the dashboard its own qbd client: add a `[[clients]]`
entry with a fresh bearer's `bearer_sha256` to qbd's config, put the bearer in a file only this
account reads, and set `api.qbd_bearer_file` to it (`api.qbd_socket` if qbd is not at
`/run/qb/qb.sock`).

The first row is the conversation, with the model it really runs on: the engine's, as the owner's
`/model` set it, read over its C6 socket (`engine.c6_socket` and `engine.owner_session`); the page
says when it differs from `engine.default_route`. Choosing a model there is the owner's
`/model <alias> --global` (ADR-0130 section 11): the next message runs on it, and so do new
conversations and the engine after a restart. Set `api.models_edit = false` to make the page
read-only. The other rows are changed in qb's own settings, not from the page: qb's config edit
would move the comments of its file. Give a route the install's keys do not name its words with
`[api.routes.<alias>]` `name = "..."` and `note = "..."`.
