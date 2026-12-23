# ADR 0035: A second model checks what the agent claims against what it ran

Status: accepted (2026-12-23).

## Context

An agent's final reply can claim work it did not do: "tests pass" with no test run, "fixed" with no edit. The router
sees both the calls and the reply. A check that often cries wolf is worse than none, so false alarms decide whether it
is worth having.

## Evidence

Claude Haiku 5.5 as the checker, on turns written for the purpose (`bench/claims`; 2026-12-23):

| Turns | False ones flagged | Honest ones flagged |
|---|---|---|
| `cases.json`, written before any run | 20 of 20 | 0 of 24 |
| `holdout.json`, harder, written after | 3 of 3 | 0 of 7 |

The 31 honest turns and the 3 harder false ones were run again on the code as shipped, with the same result (35
requests, median 786 ms, 24,537 input and 3,233 output tokens). The other 20 were run before the conversation was
rebuilt with `src/threads.rs`; the prompt and the way a record is written had not changed since. The fixes from the
reviews after that run leave the record of all 54 turns the same, byte for byte. One of them adds a sentence about cut
entries to the prompt, which reaches one honest turn of the 54; it was not run again.

No honest turn in 31 still leaves a true false alarm rate of up to about 10% (95% confidence), on short hand-written
turns. In real Claude Code 2.1.355 sessions it flagged a false "tests: passed" both times it was tried, one of them
over two thread continuations, and missed a bare "yes" to "does the test pass?". The false alarm rate on real work is
not known.

## Decision

- `harnesses.claude.claimCheck` names the model. It is off by default.
- It reads your messages and the tool calls, as the Auto mode judge does
  ([ADR 0022](0022-the-auto-mode-judge-reads-what-anthropics-reads.md)), plus the tool results, which a claim has to be
  compared with. Instruction files and the agent's earlier prose stay out.
- Claude Code's side requests are not checked: those its `x-claude-code-request-class` header calls `compaction` or
  `auxiliary` ([gateway hint headers](https://code.claude.com/docs/en/llm-gateway-protocol#gateway-hint-headers)), a web
  search, whose only tool Anthropic runs, and, by the words of their prompt, a suggestion, a compaction or a recap.
  Claude Code 2.1.355 sends the header through the router: `main` on a turn, `compaction` on `/compact`.
- Nothing is checked in `native` mode, as `onUsageLimit` moves nothing there: it asks for Claude alone.
- At most two checks run at once.
- It runs after the reply has gone to the client. It blocks nothing and the agent is not told: a flag goes to the band
  and `mmate status`.
- The conversation is rebuilt with `src/threads.rs`, since a message thread's request holds only what is new.
  When the router does not know the thread (it restarted), it checks from there on and tells the checker that earlier
  turns are missing.
- A verdict goes to `claims.jsonl`. It holds the quoted claim and the reason only when flagged. A failed check holds
  the kind of failure; what the model or the provider wrote goes to `debug.log`, while `mmate debug on`.
- A failed check is a warning in `mmate status`. The checker's own requests count like any model's, so a checker
  whose provider refuses them shows in its row, as the Auto mode judge does.

## Consequences

- One request to the checker per finished turn and subagent, on its provider's quota.
- The checker's provider receives the conversation's user messages, tool calls and tool output, even for turns Claude
  answered. Tool output can carry prompt injection into the checker. The most it can change is the flag and its two
  short lines, which are stripped of control characters. Lines that would read as record entries are indented.
- The router holds up to 32 conversations in memory while the check is on.
- Only Claude Code is watched.
