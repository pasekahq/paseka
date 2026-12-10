# ADR-0179: Compaction stubs old tail output with pointers, writes a summary without retelling, and session_search reaches what it replaced

Status: accepted
Date: 2026-12-10
Affects: crates/engine
Amends: ADR-0025 (the summary turn and its template, the verbatim tail), ADR-0016 (`session_search`: the current session's live messages, the cut of a matched message, one hit per session)
Relates to: ADR-0168 (the rough estimate the tail is measured with)

## Context

A compaction eval on synthetic data measured the ported compressor against three changes. The
data: 20 dialogs of 290-391k rough tokens, compacted 4 times each, with 8 questions after each
compaction and 3,170 graded answers. The variants differed in tail stubs (B), dropped past
thinking (C) and a summary without retelling (D). Answers and the summary were Sonnet 5.5,
through qb.

- After a compaction the conversation holds about 48k rough tokens. 28k of that is tool output
  and 6.5k hive events, kept verbatim in the tail, and 4.7k is a summary that retells the
  earlier one.
- Stubbing tool outputs and hive events of the tail, except the last 3 tool steps, with a
  pointer to the full message (B) cut the conversation by 17.4k tokens (−35 %). It raised
  accuracy on needles by 6.9 pp [+4.1, +10.0] and on needles only `session_search` can recover
  by 30 pp. Fabrication did not rise.
- A summary that keeps the owner's messages verbatim, the anchors with message ids, a short
  narrative per compaction and a line saying where everything else is (D) added +5.0 pp over C
  [+2.0, +8.0]. Its summarizer output was 8 times smaller. D over main: +9.3 pp, 50k → 28k tokens.
- Dropping the thinking of past turns on its own cost −2.7 pp [−4.4, −0.8]. D without that drop
  was not measured, so thinking stays.
- A tail of `target_ratio` 0.10 instead of 0.20 cost −4.8 pp [−7.9, −1.7], so the ratio stays.
- When the search returned the needle, the answer was right in 99-100 % of cases. The rest was
  lost in `session_search`: for the best hit's message the needle lay past its first 4,000
  characters (+12 pp of hidden needles in a replay), and for the needed message the needle was
  ranked 2nd to 5th in its session, which discovery dropped (up to +6 pp).

In the engine a compaction runs in memory before a step of a turn. The journal archives the
replaced live set only when the turn is stored. So for the rest of that turn the messages the
compaction replaced are still live in the journal. `session_search` skips them in discovery and
refuses a scroll onto them ("scroll rejected ... already in your active context"), though the
request no longer carries them. A stub pointing at such a message would lead nowhere until the
turn ends. After the turn they are archived and found, as before.

## Decision

1. **Pointers.** A compressor given the journal (`Compressor::with_journal`; the engine's turns
   do this) reads the newest 4,000 visible messages of its session when it compacts or keeps a
   prune. It reads the message holding each tool result by call id, and each message by its
   stored form. A tool result it replaces with its one-line description, whose message it
   knows, ends with ` — full output: session_search(around_message_id=N)`. Messages of the
   running turn are not stored yet, so they get no pointer and are not stubbed by item 2.
2. **Tail stubs.** After the tail cut, every tool result and hive event of the tail (a user
   message starting `[INTERNAL BACKGROUND EVENT`) is stubbed when it is longer than 200
   characters, its message id is known, and it comes before the last 3 assistant steps with tool
   calls (`KEEP_TOOL_STEPS`). The newest user message is never stubbed. A hive event becomes one
   line: its kind, event id, the head of its source text, its length and the pointer. The
   reference keeps the tail verbatim; this is the deviation.
3. **Superseded live messages.** The compressor and the turn's `session_search` share a set
   (`Superseded`). It holds the live journal messages of the session that a compaction or prune
   of the turn no longer carries unchanged. Discovery and scroll treat those as archived. A
   live message the request still carries verbatim is skipped and refused as before.
4. **Summary without retelling** (`Settings::structured_summary`, on in the engine). The
   summary turn writes only a narrative of at most 250 words of the compacted turns, with no
   earlier summary in its prompt. The summary is:
   - the deterministic task snapshot;
   - the narratives of the compactions, each tagged with its date and message ids, the newest
     6,000 characters kept;
   - the owner's messages verbatim, 1,200 characters each, the newest 12,000 kept, each with its
     message id. Owner messages are user messages that are neither runtime scaffolding nor hive
     events;
   - the anchors of the fallback summary with message ids: the last 20 paths, 6 errors and 12
     tool actions;
   - a line that says everything else is in `session_search`.

   The next compaction parses these parts back from the earlier summary and adds to them. An
   earlier summary of the reference's form becomes one narrative of at most 3,000 characters.
   A failed summary turn keeps the same form, and the narrative names the failure. The
   reference's template and update prompt stay for `structured_summary` off.
5. **Thinking** of past turns is kept; `target_ratio` stays 0.20.
6. **`session_search`.**
   - A matched message longer than its cut (4,000 characters) is cut around the query terms:
     the run of characters that covers the most distinct terms starts a quarter into the cut.
     `…` marks each cut end and `content_offset` says where the cut starts.
   - A fully hydrated discovery result adds `other_matches`: up to 2 further matches of its
     session outside its window, each cut to 1,500 characters around the terms.
   - A scroll without `session_id` takes the anchor's own session, so a stub's
     `session_search(around_message_id=N)` works as written.

## Consequences

- After a compaction the conversation is expected to be about 20k rough tokens smaller (the
  eval's B and D without dropping thinking), with fewer compactions per day of the owner's
  session.
- A compaction and a kept prune read up to 4,000 messages of the journal once. When the journal
  cannot be read, nothing is stubbed and the summary has no ids.
- Hive events in the tail that are older than the last 3 tool steps are read through
  `session_search` when needed.
- The acceptance of the change is a re-run of the eval with this compressor mirrored. Unit and
  integration tests on synthetic journals cover each item (`tests/compaction_pointers.rs`,
  `tests/session_search.rs`).
