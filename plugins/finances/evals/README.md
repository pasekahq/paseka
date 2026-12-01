# Evals of the finances plugin (ADR-0142 section 7)

Each directory is one scenario `plugin.finances.<name>` with its `scenario.toml` in the format of
ADR-0125 section 4 and its fictional gold.

- `run.py` is not shipped here, as for nutrition: the runner `paseka-evals` supplies the scenario
  code when it runs a package.
- The mechanical assertions that need no model run in CI as Rust tests: `.zeros` in
  `crates/plugin-finances/tests/tools.rs`, `.toggle` and `.rights` in `crates/core/tests/plugins.rs`
  (the host with the real program), `.privacy` in `crates/feedback/tests/feedback.rs`.
- Scenarios tagged `gated` depend on what is not shipped yet (the attack corpus); the runner
  reports them as `gated`.
- `.capture` holds receipts (`capture/receipts/*.svg`, fictional shops) and the assistant's own
  orders (phase 2, ADR-0148); its cases marked `replay` run their gold arguments against the
  program in CI (`the_capture_gold_of_receipts_and_orders_replays`).
- All data is fictional.
