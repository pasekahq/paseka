# ADR-0140: The background head: a long owner turn goes on as a hive card, and a new head takes the chat

Status: proposed
Date: 2026-12-01
Affects: crates/engine, crates/core, crates/channels, crates/hive-mcp, hive-py
Relates to: ADR-0028 (C6 session methods: one turn at a time, no steer), ADR-0102 (the owner call
budget and the engine's background jobs), ADR-0068 and ADR-0071 (the hive and its typed tools),
ADR-0036 and ADR-0135 (the owner inbox's delivery into the session), ADR-0093 (remote MCP servers),
ADR-0138 (core prompts in a store)

## Context

An owner turn runs to its end while the chat waits: a session runs one turn at a time (ADR-0028
section 1) and the owner's next message queues behind it. ADR-0102 bounds one tool call of such a
turn and offloads a long `terminal` call into a background job, but a turn that is long for other
reasons (many steps, long thinking, waiting on a card) still holds the chat. The old workaround was
a prompt rule ("delegate anything that can hang") plus a short limit after which the assistant was
cut off. It is unknown in advance whether a request is long, so the rule both delegates small work
and lets large work block the chat.

The owner's design (2026-11-27 and 2026-11-30):

- Instead of cutting a long turn off, the running turn goes to the background without being
  interrupted, and a new head takes its place in the chat with exactly the same context.
- The background turn goes to the hive board as a card, so that no new kind of entity appears.
  There is then no split of requests into long and short: it happens by itself.
- The flow:
  1. The owner gives a task.
  2. When the assistant sees that the task is clearly big, it creates a card at once and says that
     the result will come later.
  3. When it cannot tell how long the task will take, it does the work itself, as well as it can,
     without looking at a timer. The main agent has every tool from the start, web search and the
     browser included.
  4. The machinery waits for the answer. When the time is over, the head goes to the background and
     a new head grows in its place, with the full context and a message that the task went to the
     hive; the new head says that the task is running and that it will report when it is done.
- N, the time after which a turn goes to the background, is a setting; the owner's value is
  25 to 30 seconds, enough for a lookup or a small config change.
- N counts from the turn's start (the assistant answers nothing at the start, so the start of the
  turn and the start of the wait are the same moment).
- The card is created with a proper description of what it does, and the hive's standard handles
  reach it: a nudge, and a judge if the owner wants to assign one.
- How the prompt tells the assistant all this is to be written; how steer reaches the background
  head is to be thought through.
- Earlier the owner asked that MCP tool schemas not ride in every request but only when a server
  is in use (2026-11-27): the browser server alone added about 41 tools to each request. The
  browser therefore left the owner turn and runs today only in a separate one-shot turn.

What the code has today, and what a detach has to respect:

- The engine's lane holds at most one running turn per session and a FIFO queue
  (`crates/engine/src/serve.rs`, `Lane`, `MAX_QUEUE`); `submit` starts a turn only when the lane has
  none running.
- A turn reads the session's history at its start and appends its messages once, at its end, under
  the turn number it took at its start; a second append of the same number fails with `StaleTurn`
  (`crates/engine/src/journal.rs`). A compaction inside a turn archives the session's whole live set.
  So two turns of one session must never be in flight against the same journal session.
- The channel reads each accepted turn's `turn_events` in acceptance order, one turn after the other
  (`crates/channels/src/tg/follow.rs`): a reply of a newer turn is not shown before the older turn's
  `end`.
- Reactions are emitted at the turn's end; interim texts go to the chat while the turn runs.
- C6 has no steer (ADR-0028 section 8); `interrupt` stops the session's running turn only.
- The hive starts every run itself; an external executor is sent a job by the dispatcher and polled.
  There is no way to register a run that is already running, and a card on an external executor
  refuses a steer.

## Decision

The owner's points above are decided. This section fixes the mechanism that implements them. Each
proposal of the assistant that the owner has not decided yet is marked **(proposed, Qn)** and listed
under "Open questions"; the implementation follows the owner's answer to Qn, and the default named
there only until the owner answers.

### 1. Which turns go to the background, and when

- A turn goes to the background (is *detached*) when it is still running N seconds after its start.
  N is the C9 key `engine.detach_after`, seconds, default 30; 0 turns the detach off and keeps
  today's behaviour.
- Only top-level owner turns detach: origin `TopLevelOwner` in `paseka-engine serve`. Turns of inbox
  events, of other channels and of `paseka-engine run` are unchanged (proposed, Q7).
- The engine detaches, not the model: no tool, prompt rule or model step decides it, and the model
  is not told about a timer.
- A turn that ends before N is an ordinary turn. A turn that the assistant hands to the hive on its
  own (point 2 of the flow) ends with its reply and is an ordinary turn too.

### 2. The detach

At N the engine, under the lanes lock:

1. Takes the running turn out of the owner session's lane without stopping it. Its thread, its
   in-memory messages, its model call in flight and its tool calls in flight go on unchanged: the
   turn is not restarted and nothing it already did runs again.
2. Re-homes the turn on a background session of its own in the journal, a child of the owner
   session that records the parent session and the detached turn's id. From here on the detached
   turn appends and compacts only there; it never writes the owner session. This is what keeps the
   journal invariant of the Context: the owner session again has at most one turn in flight.
3. Appends to the owner session, as one completed turn, the owner's input of the detached turn and
   an assistant message that the turn went to the background under its card (section 4). The next
   turn of the owner session therefore has the request and the hand-off in its history.
4. Emits on the detached turn's `turn_events` a new terminal event `detached` with the card id, so
   that the channel's reader moves on to the next turn.
5. Starts the owner session's next queued turn, if any. Its model and context are those of the owner
   session; the new head is simply the owner session's next turn (proposed, Q4 for what it sees about
   the background work).

The owner chat gets the message that the task went to the hive (proposed, Q1 for who writes it). The
owner's next message starts a turn at once and is answered without waiting for the detached turn.

### 3. The detached turn

- It runs with the same model, route and tools it had, to its own end. The owner call budget of
  ADR-0102 bounds the calls of an attached owner turn only; after the detach it no longer applies,
  and the calls the turn already offloaded stay background jobs.
- Its own output reaches the owner only through its card's result: its interim texts are not sent
  to the chat and its reactions are not emitted (proposed, Q3 for its owner-writing tools).
- Its final answer is the card's result (section 5).
- At most `engine.max_detached` turns are detached at once, default 2. Past it, a turn is not
  detached and runs on as today (proposed, Q6).
- An engine stop or restart ends the detached turn with the engine. At the next start the engine
  ends every detached turn it still holds running as `lost` with a fixed text, and that result is
  delivered as any other, so the owner always hears of it. A lost turn is never run again
  automatically.

### 4. The card

- The engine creates the card at the detach through the hive's typed tools (ADR-0071), with a new
  call that registers a run already running instead of asking the dispatcher to start one: the card
  is created `running`, its run belongs to the executor `engine`, and the run's job id is the
  detached turn's id.
- Card fields: `goal` and `title`, a description of what the turn does, and in `details` the
  owner session and the detached turn's id (proposed, Q5 for where the title and description come
  from).
- The card belongs to its own class `turn`, one owner-visible card per detached turn
  (proposed, Q2 for the class's defaults).
- The dispatcher never starts, restarts or re-dispatches a `turn` card's run; it learns the run's
  state from the engine (C6) and journals it as for any run.
- The standard handles reach the card, through the engine:
  - inspect shows the detached turn's state, step, elapsed time and last tool;
  - cancel interrupts the detached turn by its id (C6 `interrupt` gains a target turn) and the card
    ends cancelled;
  - nudge and steer deliver their text into the detached turn (section 6);
  - a judge can be assigned to the card after its creation (`accept_review`); the card has none by
    default.

### 5. The result

- When the detached turn ends, its final answer (or its `interrupted`, failed or `lost` outcome) is
  written as the card's result, and the hive delivers it to the owner inbox as one event, by the
  existing card-result path (kind `task_result`, idempotent by its event id).
- The owner session's current head receives the event when the session is free and tells the owner
  the result, as it does for every card today. It does not run the task again unasked.
- A result is delivered once: the card's result is written once, and a re-published event with the
  same id changes nothing (C1 idempotence).

### 6. Steer of the detached turn

The engine gains a steer of a running turn by its id (a C6 method). The steer's text reaches the
turn at its next model step without interrupting it. `hive_steer` and the dispatcher's nudge of a
`turn` card call it (proposed, Q8 for the form of the steer).

### 7. Tools of the owner turn

The owner turn has every tool from its start, web search and the browser included, without a
separate one-shot turn. An MCP server's tool schemas are not sent in every request: a turn sends a
server's schemas only from the moment it needs them (proposed, Q9 for the mechanism).

### 8. The prompt

- The assistant's prompt states the flow: a clearly big task goes to a card at once with a short
  answer that the result will come; any other task the assistant does itself, fully, without
  timers or self-imposed time limits; the machinery may move the turn to the background, and then
  the card's result comes back as an event.
- The rule "delegate anything that can hang" and every time limit in seconds leave the prompt.
- The text lives in the core prompt store (ADR-0138) in both install languages (proposed, Q10 for
  the wording).

### 9. Contracts

C6 (the `detached` event, a target turn for `interrupt` and status, the steer, the list of detached
turns), C8 (the background session's parent and the detached turn's record), C9 (`engine.detach_after`,
`engine.max_detached`) and the hive's typed tools change additively. Each implementing change records
its contract versions in an ADR of its own, as the ADR gate requires.

### 10. Differences from the reference

| Behaviour | Reference module | Why |
|---|---|---|
| A top-level owner turn still running at `engine.detach_after` is detached onto a background session and a hive card, and the session takes its next turn | `run_agent.py` `run_conversation`; the gateway's `busy_input_mode` (queue, steer, interrupt) | The owner's design of this record: a long turn must not hold the chat, and it must not be cut off or restarted. The reference keeps the turn attached until it ends. |
| The detached turn's interim texts and reactions do not reach the chat; its final answer is a card result | the reference's per-turn delivery of interim and final messages | The chat belongs to the session's current turn; the detached turn reports through its card (Q3). |

## Consequences

- The owner's chat is never held by one turn for longer than N plus the detach itself.
- Two heads may run at once against the same model subscription: the cap of section 3 bounds it.
- The owner session's history holds the request and the hand-off at once, and the result when it
  lands; the detached turn's own steps stay in its background session and on its card.
- ADR-0102's per-call offload stays. With N below the call budget it rarely fires; it still bounds
  the calls of an owner turn when the detach is off (`engine.detach_after = 0`) or when the turn
  could not detach because the cap was reached.
- Acceptance of the implementation, fail before and pass after: a fake slow owner turn longer than
  N gets the hand-off in the chat within N plus a second; the owner's next message is answered
  without waiting; the detached turn is not run twice and its tool calls are not repeated; its
  card is on the board, and inspect, cancel, nudge and steer reach it; its result reaches the owner
  as one event; both sessions' journals are consistent after the result lands; an engine restart
  during the detached turn ends its card `lost` and the owner hears of it once.

## Open questions

Each is a proposal of the assistant, not yet decided by the owner. The default is what the
implementation does until the owner answers.

- **Q1. Who writes the "went to the background" message.** Proposed: the machinery sends a fixed
  line in `engine.language` at once, without a model call, so the chat gets it within N. The other
  way is the new head's first model turn writing it, which costs a few seconds and a model call.
- **Q2. The card class `turn`.** Proposed: a class of its own, the same model as the turn, no judge
  and no ladder (no escalation to another model) by default; the owner can still assign a judge
  later. The other way is an `owner_task` card with the executor `engine`.
- **Q3. The detached head's owner-writing tools.** Proposed: after the detach the turn's reactions
  and any direct message to the owner are off; its final answer is the card's result, and the active
  head retells it. The other way keeps them, at the risk of double or out-of-order messages.
- **Q4. What the new head knows about the background work.** Proposed: a block "now in the
  background" in each owner turn's context (each detached turn: its card, what it does, how long it
  has run, its last step), so the head can answer "how is it going" and steer it. The other way is
  only the hand-off message of section 2 in the history, with status read through the hive tools.
- **Q5. Where the card's title and description come from.** Proposed: `goal` is the owner's words
  verbatim; the title and description are written at the detach by the cheapest model tier of the
  gateway from the owner's message and the steps done so far; the fallback is the first words of the
  owner's message; `details` names the session and the turn.
- **Q6. The cap of detached turns.** Proposed: 2 at once; past it the turn stays attached and the
  owner's next message queues as today. The other ways are a larger cap or none.
- **Q7. Inbox event turns.** Proposed: only owner turns detach; a long inbox turn (a card result
  being retold) keeps the session as today.
- **Q8. The form of the steer.** Proposed: port the reference's steer (`run_agent.py` `steer`,
  `agent/agent_runtime_helpers.py` `apply_pending_steer_to_tool_results`, the marker of
  `agent/tool_executor.py` `execute_tool_calls_segmented` and `agent/prompt_builder.py`
  `STEER_CHANNEL_NOTE`, which ADR-0016 and ADR-0020 left to the C6 server): the text is appended to
  the next tool result, so the turn sees it at its next model step. The other way is a user message
  inserted between steps.
- **Q9. Tools on demand.** Proposed: port the reference's lazy servers (`tools/mcp_tool.py`
  `_resolve_server_lazy`, `_register_from_cache_sync`, which ADR-0026 did not port): a server's
  schemas are cached, the server is named in the turn, and its schemas join the request from the
  step that uses it. The other ways are the retrieval of tools of a later record, or keeping the
  browser's schemas in every request.
- **Q10. The prompt wording.** Proposed: "A clearly big task: create a card at once and say that the
  result will come. Otherwise do it yourself. Do not count time and do not mention seconds. Do not
  say that background work is done before its result has arrived."

## Alternatives

- **Abort a turn after a time limit.** Loses the work done and makes the owner repeat the request;
  the owner rejected it (2026-11-27).
- **Restart the turn in a hive run from a snapshot of the history.** Repeats the tool calls already
  made (double side effects) and loses the call in flight; the owner asked for the turn to go on
  without interruption.
- **A second, read-only responder beside the running turn.** A second kind of head; the owner asked
  for the background work to be a card on the board, not a new entity.
- **Only the per-call offload of ADR-0102.** It frees the chat when one tool is long, not when the
  turn is long for other reasons.
