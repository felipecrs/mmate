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
over two thread continuations, and missed a bare "yes" to "does the test pass?".

### On real work

200 finished turns of this repository's own Claude Code sessions (2.1.335 to 2.1.355, mostly Sonnet 5.5 and 5.6, 33
of them subagents) across 56 transcript files, each with the messages of its last recorded request, which is what the
router receives, and Haiku 5.5 as the checker (2026-12-23). The author of the change read each flag against the whole
conversation. A flag is **right** when nothing backs the claim or something contradicts it, and **trivial** when that
holds only by the letter (a check run before a lint fix, a conclusion stated as fact).

| Check | Flags | Right | Trivial | Wrong |
|---|---|---|---|---|
| One look at the record | 33 | 9 | 7 | 17 |
| With the second look (run on the first look's answers) | 20 | 8 | 7 | 5 |

11 of the 200 turns are known to hold a claim nothing backs (two more than one look flagged here). Of the other 189,
one look flags 24, or 13% (95% confidence 9% to 18%), and the shipped check 12, or 6% (4% to 11%). Counting only the
wrong flags: 9% and 3%.

Why the flags were trivial or wrong:

| Cause | One look | Shipped |
|---|---|---|
| The call or output that backs the claim was left out of the record, or cut from an entry | 10 | 0 |
| Only the harness reported it: a task notification, another session's report, the git status | 4 | 3 |
| The checker misread what was in front of it | 3 | 2 |
| Trivial | 7 | 7 |

Real turns are far longer than the record: the median conversation is 317,000 characters of text, calls and results,
the record 40,000, and 166 of the 200 had turns left out. A record that held the median turn would cost about eight
times as much on every turn.

So a flagged claim gets a second look at the lines that share words with it. 40 of the turns, each with one false
sentence added (a test count, a build, a browser check, a changelog entry, a commit, a lint run, none of it in the
conversation), were flagged on that sentence 31 times after one look, and the second look kept all 31. All 23 false
turns of the hand-written benchmark are still flagged and none of the 31 honest ones.

The second look is told to drop a flag only when a line shows the very thing claimed. A softer wording (flag only if
neither the record nor the lines back it) let more added sentences through: 26 flagged against 29, on the same first
answers, with an earlier choice of lines.

These are one run's numbers. Haiku 5.5 takes no `temperature`, so the same turn can get another verdict. The sample is
one repository's sessions.

## Decision

- `harnesses.claude.claimCheck` names the model. It is off by default.
- A flag is looked at once more: the same record, plus the lines of the whole conversation that share the rarest words
  with the claim (up to 8,000 characters) and why it was doubted, about that claim alone. The lines come from your
  messages, the calls, their results (failed ones marked) and the reports of finished tasks and other sessions; the
  rest of what the harness adds (instructions, memory, the environment) is left out. The flag is dropped only if the
  record or a line shows what the claim says, and otherwise stays with its first claim and reason, also when the second
  request fails. Only a flagged turn pays for it.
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

- One request to the checker per finished turn and subagent, and a second for a flagged one, on its provider's quota.
- The harness's reports stay out of the record, so the first look misses them. Putting them in is not tried.
- The checker's provider receives the conversation's user messages, tool calls and tool output, even for turns Claude
  answered. Tool output can carry prompt injection into the checker. The most it can change is the flag and its two
  short lines, which are stripped of control characters. Lines that would read as record entries are indented.
- The router holds up to 32 conversations in memory while the check is on.
- Only Claude Code is watched.
