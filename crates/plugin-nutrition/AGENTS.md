# AGENTS.md — `paseka-plugin-nutrition`

The program of the nutrition product plugin (ADR-0126 section 11, ADR-0129): one C12 `Request` on
stdin, one `Response` on stdout per run; the store `store.sqlite` in the directory the host names.

Read the root `AGENTS.md` first. Rules specific to this crate:

- Speak only C12: the host runs this program once per operation under the connectors' launcher
  (ADR-0128 section 5); it has no network, no other file than its store and its package, and
  never a model.
- Every number the owner sees about food is computed here, once: the agent and the clients only
  show it. The seven values are required on every item (a number, or `null` for unknown); unknown
  is never summed as zero; an estimate stays marked.
- The store changes only by a new migration in `plugins/nutrition/schema/NNNN-<slug>.sql`, applied
  forward on `migrate`; never edit an applied one. The tools' input schemas live in
  `plugins/nutrition/schema/tools.json`; the argument types here deny unknown fields and must
  match it.
- The package is data: nothing of `plugins/nutrition/` is compiled in; migrations and the seed are
  read from the package directory of the request.
- Fictional data only in tests, seeds and evals.
- Check: `python3 -m ci.broad_check` from the repository root.
