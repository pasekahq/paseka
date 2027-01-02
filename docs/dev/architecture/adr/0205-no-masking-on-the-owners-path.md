# ADR-0205: No masking on the owner's path

Status: accepted
Date: 2027-01-02
Affects: crates/engine, crates/channels, crates/hive-mcp, hive-py, contract:C9
Amends: ADR-0016 (section 5 and the malformed-grep warning), ADR-0026 (the masking of MCP results),
ADR-0034 (the redaction of turn text before C6), ADR-0071 (the masking of `hive_inspect`), ADR-0092
(which shapes the trace masks), ADR-0128 (the redaction of tool results)
Relates to: ADR-0127 and ADR-0131 (the guards of feedback, unchanged), ADR-0083 (the guest gate, a
service of its own, unchanged)

## Context

- The owner, in his chat with the assistant (msg 24506, 2027-01-02): there must be no filters there at
  all. The same day (msg 24508): "Take it out of Paseka altogether; everything must reach the user
  without filters."
- `security.redact_secrets = false` did not do that. It switched off one of several maskings: the text
  of a turn on its way to C6, compaction, the error texts of `terminal`, MCP errors and the values of
  the stash were masked whatever it said.
- The masking turned a phone number into `+357****3456` and a token into its two ends, in the chat and
  in what the model read, so neither could use them. The engine serves only the owner of the install:
  it hid the owner's own data from the owner.

## Decision

1. Nothing on the owner's path is masked, in any install and without a setting. That is the `interim`,
   `final`, `reaction` and failure line of a turn handed to C6; every tool result, built-in, MCP or
   detached, its error text and spill file; the input, the prompt and the summary of a compaction (the
   prompt no longer tells the model to write `[REDACTED]`); and what the hive's tools and board show of
   command lines, commits, remotes and files, and the report of a run, also when the head wrote no file
   and its last message is the report.
2. A value of the stash that a tool prints is shown as it is. `{{secret:NAME}}` in the arguments of
   `terminal`, `write_file` and `patch` is filled in as before: that is not a filter. The value still
   stays out of the chat and the model's context unless a tool prints it.
3. `security.redact_secrets` does nothing. C9 keeps the key, so that a file that holds it, with any
   value, still loads and upgrades; `PASEKA_SECURITY_REDACT_SECRETS` is not read.
4. Masking stays where text goes to a log or off the host. `tools::redact` serves only the command of
   the debug trace (ADR-0092), the stderr line of the malformed-grep warning (now always masked), the
   MCP connect warnings and failed internal calls, and the lines of `paseka-ummanu`. The Bot API
   errors of `paseka-tg`, the hive's `head.log` and the excerpts quoted from it, the guards of bug
   reports and the guest gate keep their own.

## Consequences

- A secret a tool prints reaches the model, the journal and the transcripts, and with them the archive,
  the garden's input and the backups. The owner accepts that. `docs/secrets.md` says how to use a
  secret without printing it.
- `read_file` still refuses `.env` files and the web tools still refuse a URL that carries a token:
  both are refusals, not maskings of a text, and the second guards what leaves the host.
- The night's prompts still tell the model not to write a secret into a fact: they decide what is
  remembered, not what the owner is shown.
