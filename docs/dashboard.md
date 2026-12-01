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
from a cache at once and refreshes behind. Every plugin that is on adds a tab drawn from its view
spec ([product plugins](plugins.md), for example nutrition with calories, protein, fat and carbs).
The core prompts are edited here too: they are kept in a store with the history of versions, the
web edits them, and the assistant can only propose a change (ADR-0138).

## Settings

Every setting lives in Settings (ADR-0130 section 10): General (look, time, server, session),
Plugins (each plugin's switch and, on its own page, its settings) and Models and subscriptions.
A plugin's tab has a gear "Settings" that leads to its page; the search field at the top finds
any setting, general or of a plugin, and a plugin setting found there can be saved in place.

## Models and subscriptions

Settings → "Models and subscriptions" (ADR-0130 section 9) shows which model and effort each qb
route runs, on which ladder step, and the logins by name with their state and limits; key values
and credential files are never shown. It needs `qb.socket` in `paseka.toml` (the engine's key).
For the logins' state and windows, give the dashboard its own qbd client: add a `[[clients]]`
entry with a fresh bearer's `bearer_sha256` to qbd's config, put the bearer in a file only this
account reads, and set `api.qbd_bearer_file` to it (`api.qbd_socket` if qbd is not at
`/run/qb/qb.sock`). A switch is qb's own edit of the gateway config (`PUT
/v1/model/config/routes`, with a backup beside the file); set `api.models_edit = false` to make
the page read-only, for example when the gateway also serves another assistant.
