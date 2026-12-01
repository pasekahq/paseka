# Evals of the garmin source plugin (ADR-0151)

Each directory is one scenario `plugin.garmin.<name>` with its `scenario.toml` in the format of
ADR-0125 section 4. The mechanical assertions run in CI as Rust tests against a scripted Garmin
(no network): `crates/plugin-garmin/tests/tools.rs` and, for the broker, the secret and the job,
`crates/core/tests/plugins.rs`. All data is fictional.
