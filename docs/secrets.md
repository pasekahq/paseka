# Secrets the assistant uses without seeing them

Stash level 1 ([ADR-0128](architecture/adr/0128-stash-level-1.md)) keeps passwords, tokens
and keys out of the chat, the engine's journal and the model's context:

1. Send `/secret` to the bot. It answers with a button `🔐 Add a secret` (`🔐 Добавить секрет`);
   the link works once, for 15 minutes.
2. The button opens a form (a static page on GitHub Pages, `stash.form_url` names another): a
   name such as `github_token`, an optional comment, and the value, multi-line for a key file.
   The value is encrypted on the phone to a one-time key of your server and comes back through
   Telegram, which only carries the ciphertext. The bot answers that the secret is saved.
3. Ask the assistant to use it by name ("push with my github_token"). It writes
   `{{secret:github_token}}` where the value belongs; the value is filled in only when the command
   runs or the file is written, and any value in a tool's output comes back to the model as its
   `{{secret:NAME}}`.

`/secrets` lists the names and comments, `/secret_delete NAME` deletes one. The store is
`$HOME/.local/state/paseka/telegram/stash` (or `stash.dir`): `secrets.json` with every value
encrypted under the key file beside it, both 0600, and backed up with the rest of the state. The
key lies on the same host: this keeps values out of plain-text files, backups read as text, the
chat and the model, but it does not stop root or the assistant itself, which level 1 trusts.
