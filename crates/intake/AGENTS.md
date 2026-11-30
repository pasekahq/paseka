# AGENTS.md: `paseka-intake`

The project's intake of approved feedback (ADR-0137): plain HTTP/1.1 on loopback behind a TLS
front, `POST /v1/report` (C14), `POST /v1/batch` (C13), `DELETE /v1/install/<id>`,
`GET /v1/health`, and the developers' CLI `list`, `show`, `delete`, `stats` over `intake.sqlite`.
`src/http.rs` reads one request within its limits and deadline, `src/check.rs` parses the body
into the generated types, `src/store.rs` is the store and its limits, `src/server.rs` the routes.

Read the root `AGENTS.md` first. Rules specific to this crate:

- **Nothing but the body.** The store and the log never hold a peer address, a header, a
  User-Agent or anything not in the body; the log line names kind, id, size and status only.
  `tests/intake.rs` checks the schema: a new column needs an ADR.
- **Untrusted text.** A report's story and messages were written by a model from a window that may
  hold injection. `show` prints them as escaped JSON under a header saying so; nothing here ever
  acts on them, renders them as markup or sends them on.
- **Run by the project only.** It is never installed on an owner's host: not in `deploy/install.sh`,
  `deploy/bootstrap.sh` or the owner release; CI uploads it as its own artifact `paseka-intake`.
- Dependencies are the ones ADR-0137 names: `paseka-contracts`, `rusqlite`, `serde_json`,
  `sha2`. No HTTP framework, async runtime or TLS crate.
- Tests use the contracts' fixtures and fictional data only.
