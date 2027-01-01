# Sprints of ummanu

[ummanu](https://github.com/pasekahq/ummanu) is a pipeline of coding agents. When you run both ummanu
and Paseka, your assistant can be the product owner of ummanu's sprints, and you stay above it.

- By itself, every ten minutes, Paseka looks at ummanu's board. The assistant settles the questions
  that are its to settle, in a background session that writes nothing to the chat.
- A question only you can settle comes to the chat: the options, what depends on them and what the
  assistant recommends.
- When a sprint ends or stands still, the assistant hears of it and
  [tells you](#when-a-sprint-ends-or-stands-still) when you have to know.
- In the chat you can ask the assistant to open a sprint, ask how a sprint stands, and answer a
  question. Before it opens a sprint it shows you the goal and the Definition of Done and waits for
  your yes, unless you told it to open the sprint without asking.

## Set it up

Run the commands of Paseka as the account that owns the assistant. Everything done on ummanu's host is
in ummanu's page [External PO clients][external-po].

1. On ummanu's host, [switch the executor][executor] and [issue a token][tokens] with an actor of its
   own for Paseka. It worked when `ummanu-po-mcp.service` runs there and you have the token.
2. The tunnel, only when ummanu is on another host. Paseka takes only a loopback address, so the
   host of Paseka has to open an [SSH tunnel][tunnel] and keep it up, also after a restart of the
   host. Paseka does not start it for you. The line for a key that can do nothing else is in
   [ummanu's page][key]. Step 6 shows whether the tunnel works.
3. The token. Send the bot `/secret UMMANU_TOKEN`, open the form, give `UMMANU_TOKEN` as the name
   and the token alone as the value ([secrets](secrets.md)). The bot answers
   `Secret «UMMANU_TOKEN» saved.`, and `/secrets` lists the name. A new token needs no
   restart. To keep it under another name, set that name as `secret` under `[ummanu]`.
4. The address, in `~/.config/paseka/paseka.toml`. With a tunnel on another local port, put that
   port here:

   ```toml
   [ummanu]
   url = "http://127.0.0.1:8078/mcp"
   ```

   The command of step 6 reads the file itself, so you can run it before the restart. Do that: the
   engine does not start with an address it refuses.
5. The restart of the two services that read the address:

   ```sh
   systemctl --user restart paseka-plugins.service paseka-engine.service
   ls ~/.local/state/paseka/engine/brain/skills/core/ummanu-sprints
   ```

   `paseka-engine.service` gives the assistant the tool `ummanu`, `paseka-plugins.service` the skill
   `ummanu-sprints`. It worked when the second command shows `SKILL.md` and `paseka status` shows the
   engine `up`. An install of [profile `system`](install.md#profiles) runs the engine in a system unit:
   restart that one as root with `systemctl restart paseka-engine.service`.
6. The check of the connection:

   ```sh
   paseka-ummanu check
   ```

   It worked when it prints one line with your numbers:

   ```text
   ummanu answers at http://127.0.0.1:8078/mcp: products 2, open sprints 1
   ```

   Any other line says what is wrong: [when the check fails](#when-the-check-fails).
7. The look every ten minutes, a series of the [hive](install.md#hive):

   ```sh
   paseka-ummanu register
   ```

   ```text
   the run over ummanu's questions is the hive's series CARD
   ```

   `paseka-hive show CARD` with the id of that line shows the schedule `cron */10 * * * *`, the next
   start and one line for each run. `paseka-hive show` with the id of a run shows what the run said.
   To look at once, run `paseka-ummanu run`:

   ```text
   ummanu: questions for the assistant 1, turns started 1, sessions still at work 0; questions for the owner 0, handed over 0; sprints followed 1, events given 0
   ```

   `sprints followed` counts the sprints the run looked at, `events given` the ends and stalls it
   handed to the assistant. `not handed over for want of an event id CARD` means that ummanu has no
   record of the hand-over of that card, so your answer could not be passed back and the question does
   not come to the chat: answer it on the card's page in ummanu's dashboard.

   When the hive is set up, a rerun of the install command registers the series too.

## What it needs

- `ummanu.url` in `paseka.toml` is the switch. Without it there is no tool, no skill and no run. The
  variable `PASEKA_UMMANU_URL`, set only for `paseka-engine.service`, brings the tool without the
  skill, so set the address in the file.
- Without the hive there is no scheduled run. The chat works: you can open a sprint, ask how it stands
  and have the assistant look at the questions. By itself nobody looks at them, and no question, end
  or stall of a sprint comes to the chat.
- When the two are on different hosts, keep both clocks right. Your answer counts only when your
  message is later than the hand-over of the question, and the hand-over has the time of ummanu's
  host.

## Who decides what

| The assistant decides | Only you decide |
|---|---|
| technical forks | a change of a sprint's goal or scope, also through a comment |
| the order of work | spending money |
| whether the evidence meets the Definition of Done | deleting data |
| small clarifications that keep the goal and the scope | a production that is not in the sprint's `allowed_productions`, and any production for a card without a sprint |
| | what needs a key or an access only you hold |

When the assistant is not sure whose decision it is, it is yours. Only your own message in the chat
lets it open a sprint or pass on your answer. The rest of the table is what the assistant is told to
do; what ummanu's server itself refuses is in [its table of powers][powers].

### How your answer goes back

Answer in the chat, in your own words, typed or as a voice note. The assistant passes your words on as
you wrote them: one or more whole lines of one message, no summary and no translation. Paseka compares
them with your message and refuses anything else. So:

- Put the whole answer into one message. What belongs to something else goes on lines of its own.
- With several questions open, say which one you answer.
- A forwarded message is not an answer.

Sometimes the assistant asks again although you answered. Paseka keeps your last 8 messages in memory
only, so a restart of `paseka-engine.service` before your answer went back forgets the message. Write
the answer once more, as a new message. If it is refused again and again, look at the clock of
ummanu's host.

## When a sprint ends or stands still

Paseka follows each sprint it has seen open and tells each of these once:

| What happened | What comes to the chat |
|---|---|
| ummanu stopped the sprint early | a message at once: how far it got and, when it used up its limit of restarts, that this is why |
| nothing in an open sprint changed for 6 hours: its cards, resume, comments, Definition of Done | a message at once. It comes again only after something changed and the sprint stood still for another 6 hours |
| the sprint ended as planned | its result, only when you asked for this sprint or wait for it |

While a question of the sprint waits for you, no stall is told: you were asked already. A sprint that
ended before Paseka first saw it open is not told either. "At once" is the next look at the board,
within ten minutes.

## When ummanu is away

When you ask about a sprint, the assistant says that ummanu does not answer, and why. It tells you
nothing about the state then. The scheduled run writes nothing to the chat. Its own line gives the
reason and ends with `The next run looks again`.

A run that needs you, such as one whose token is refused, writes nothing to the chat either. When no
question comes for long, run `paseka-ummanu check`. When it passes, run `paseka-ummanu run`: its line
also says when a question could not be handed to `paseka-inbox`, which the check does not try.

After ummanu is back, the next run picks up the questions, within ten minutes. Nothing has to be
restarted. If you answered a question in the meantime, ask the assistant to pass your answer on
again, or write it once more.

The assistant gets up to three turns for a question that keeps waiting, about 20 minutes apart. After
that no run starts another: ask in the chat what waits and have it settled there.

### When the check fails

`paseka-ummanu check` prints one line that begins with `paseka-ummanu check:` and says what to do. It
never shows the token.

| The line says | What to do |
|---|---|
| `the ummanu integration is not set up` | set `url` under `[ummanu]` (step 4) |
| `ummanu.url (PASEKA_UMMANU_URL) must be an http:// URL whose host is 127.0.0.1, [::1] or localhost resolving only to loopback` | correct the address; another host needs the tunnel (steps 2 and 4) |
| `the stash has no UMMANU_TOKEN` | save the token under exactly this name (step 3) |
| `no stash to read UMMANU_TOKEN from` | set `stash.dir` in `paseka.toml`, then save the token (step 3) |
| `cannot read UMMANU_TOKEN from the stash` | repair the stash, or save the token again (step 3) |
| `UMMANU_TOKEN in the stash holds a line break, so it is no token` | save the token again, alone and on one line (step 3) |
| `nothing answers at http://127.0.0.1:8078/mcp` | start `ummanu-po-mcp.service` on ummanu's host, and the tunnel |
| `no answer from http://127.0.0.1:8078/mcp within 10 s` | look at the same service and at the tunnel, then try again |
| `http://127.0.0.1:8078/mcp refused the token in UMMANU_TOKEN (401)` | issue a new token on ummanu's host (step 1) and save it (step 3) |
| `what answers at http://127.0.0.1:8078/mcp is not ummanu's server for product owners` | another program has this port: correct `url`, or the port of the tunnel |
| `ummanu answered the error CODE: MESSAGE` | read the log of `ummanu-po-mcp.service` on ummanu's host |

## Turn it off

1. Delete the line `url` under `[ummanu]` in `paseka.toml`. Do not leave it empty: the engine refuses
   an empty address and does not start.
2. Restart the two services:

   ```sh
   systemctl --user restart paseka-plugins.service paseka-engine.service
   ```

   The tool and the skill are gone: `skills/core/` has no `ummanu-sprints` any more.
3. Run `paseka-ummanu register`. Without the address it stops the series:

   ```text
   the ummanu integration is off: stopped the run over ummanu's questions, the hive's series CARD
   ```

   It prints nothing when there was no series. `paseka-ummanu unregister` stops the series whether the
   address is set or not.
4. Send the bot `/secret_delete UMMANU_TOKEN`. It answers `Secret «UMMANU_TOKEN» deleted.`
5. Stop the tunnel if you have one.
6. On ummanu's host, [revoke the token][tokens] and [set the executor back][service].

An open sprint does not end with this. It goes on at ummanu, and its questions wait there for whoever
is the product owner next.

[external-po]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md
[executor]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#1-switch-the-executor-and-upgrade
[tokens]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#issue-list-and-revoke-tokens
[tunnel]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#3-open-a-tunnel-from-another-machine
[key]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#paseka-or-another-assistant
[powers]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#powers
[service]: https://github.com/pasekahq/ummanu/blob/main/docs/operations/external-po.md#the-service
