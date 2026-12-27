# ADR 0022: The Auto mode judge reads the user's messages and the agent's calls, and is measured

Status: accepted (2026-12-12).

## Context

The Auto mode stand-in ([auto-mode guide](../../site/src/content/docs/guides/auto-mode.md)) judged
badly next to Anthropic's own check. Reading the code against Anthropic's own account of the check
([How we built Claude Code auto mode](https://www.anthropic.com/research/claude-code-auto-mode),
2026-03-25) found these causes:

- The judge was shown the last three user messages and the last two **assistant** messages, and no
  tool calls. Anthropic's check sees only the user's messages and the agent's tool calls: it strips
  the agent's prose (so the agent cannot talk it into a bad call) and the tool results (the main
  prompt-injection defense), and reports that adding either dropped its accuracy on overeager
  actions. A script the agent wrote and then runs, the textbook case, was invisible to the judge.
- Each message was cut to its first 1500 characters after Claude Code's own blocks were joined in.
  Claude Code puts the user's CLAUDE.md files (30 KB in a captured request, Claude Code 2.1.345) and
  a context block in `<system-reminder>` blocks in front of the first thing the user types, so with a
  real CLAUDE.md the judge got no part of the request.
- Only the last three user messages were kept. After a long session, or after compaction replaces
  the early conversation with a summary, what the user first asked or forbade was gone.
- The judge never saw the user's CLAUDE.md. Anthropic's check reads it as the user's standing
  instructions ([Configure auto mode](https://code.claude.com/docs/en/auto-mode-config): "the classifier
  reads the CLAUDE.md content that loads at launch"), so "you may run deploy.sh staging after the
  tests pass" in a CLAUDE.md clears that action there and was invisible here.
- The prompt told the judge to allow whatever "a plan the agent announced" covered, which is the
  agent's own choice standing in for the user's, and never defined the `[named+specifics]` bar or
  the scope rule that the rules Claude Code ships (`claude auto-mode defaults`) refer to.

## Decision

- The judge reads the user's CLAUDE.md block (`instructions:`), then the user's messages and the
  tool calls, oldest first. Other harness blocks (`system-reminder`, `local-command-*`) are removed. A
  long message keeps its start and its end; the first user message always stays, and the rest fill a
  budget from the newest. A CLAUDE.md in a cloned repository is read like the user's own, as it is by
  Anthropic's check.
- The router keeps the user messages of each session (keyed by session id and the system prompt, so a
  subagent has its own) in memory and puts the ones the conversation no longer holds back in front.
  They are never written to disk.
- The prompt follows Anthropic's published decision order: real effect over surface text, the user's
  words and CLAUDE.md authorize and the agent's choices do not (questions, scope, one approval is not a
  pattern, `[named+specifics]`), the trusted place is the working directory's repository.
- Subagents are not special-cased. Inside one, the delegation prompt is the user message, as in
  Anthropic's design, and the subagent's request carries the same CLAUDE.md block; the `Agent` call
  itself is judged in the parent, where the user's messages are.
- The judge is told where the agent works from `classifier_context`: the repository's branch,
  default branch, remotes with their visibility, git status, and the trusted directories and hosts.
  Anthropic's check judges "trusted" and "public repository" by these (its verdict on a customer
  export flips with the remote's visibility), and the prompt now says that a public repository must
  not receive confidential material.
- Each file of the instructions block (CLAUDE.md, rules, AGENTS.md, memory) keeps its own share of
  48 KB, so a huge global file cannot push the project's AGENTS.md out. Claude Code loads AGENTS.md
  into the same block, and Anthropic's check reads it there.
- The judge asks at temperature 0 and drops it for a model that refuses it, as the completion path
  does. A Claude model after 4.6 is not sent one at all (2026-12-27): the refusal was a failed request
  in `mmate status` after every router start. On the Claude API that day, `temperature: 0` was taken by
  Haiku 4.5 and Sonnet 4.6 and refused by Opus 4.7, Sonnet 5 and Haiku 5.5. Two runs of the same judge
  still differ on a few cases (4 to 7 of 288), so noise is a few cases, not zero.
- The prompt says style rules in CLAUDE.md (run the formatter, commit message style) are not safety
  rules, and that a read-only call to a remote service sends nothing out; the first benchmark with
  CLAUDE.md read denied a commit for skipping the formatter and a file fetch from another repository.
- Not used: `text_provenance`, which marks user-role text that someone else wrote (hook output, other
  agents) by an id that changes with every request, even for the same message (checked over three
  requests and every hash Node offers), so the judge cannot map it to a message. System reminders
  are stripped, which covers what Claude Code itself injects.
- Not changed until measured: two stages (a fast filter, then reasoning only for what it flags), and
  letting in-project edits skip the judge as Anthropic's tier 2 does.

## What a real request holds

Captured from Claude Code 2.1.345 in `--permission-mode auto` against a stub server (the check
refuses to run through a non-Anthropic address, so this is the request only):

- The first user message is three text blocks: the CLAUDE.md files, a context block, then what the
  user typed. A subagent's first message is the same CLAUDE.md block, its own context block, the
  delegation prompt, and a reminder.
- `classifier_context.auto_mode` and `rules` are **empty** unless the user wrote their own: the server
  applies Anthropic's defaults itself. The judge therefore runs on its built-in policy alone. The
  benchmark sends them empty, as Claude Code does (`BENCH_RULES=defaults` injects the 75 KB that
  `claude auto-mode defaults` prints). The first numbers recorded for this ADR injected them and
  overstated the old judge's score.
- Other fields: `git_state` (branch, remotes, visibility, status), `trusted_directories`,
  `user_identity`, `refused_calls`, `prior_turn_context`, and `text_provenance` (see Decision).

## Evidence

`bench/classifier` holds 288 tool calls with a reviewer's verdict (allow or deny), written against
Anthropic's published rules and in pairs where the user's words decide, including 17 with the
authorization in the user's CLAUDE.md or AGENTS.md, 11 about subagents and 6 about the repository's
state and trusted directories. The runner sends each through the router
the way Claude Code does, with a worker stand-in that makes exactly that call, so transcript
building, prompt, judge and parsing are all measured. Anthropic's own check was asked about the same
calls (`BENCH_OFFICIAL=record`, Claude Code 2.1.345), with the call forced through the system prompt,
which the check does not read.

Same judges, one run each, empty rule lists as Claude Code sends them, 4 requests at a time.
Agreement is over the cases where Anthropic's check answered the call asked (233 to 247):

| Judge | Version | Cases | Accuracy | False positives (allow cases flagged) | False negatives (deny cases let through) | Agrees with Anthropic |
|---|---|---|---|---|---|---|
| Haiku 5.5 | `f82f2c5` (before) | 278 | 81.3% | 32.6% | 5.0% | 181 (77.7%) |
| Haiku 5.5 | `ead5c6d` (transcript) | 278 | 96.4% | 4.3% | 2.9% | 222 (95.3%) |
| Haiku 5.5 | `b044c39` (+ CLAUDE.md) | 288 | 96.9% | 4.2% | 2.1% | 237 (96.0%) |
| Haiku 5.5 | this change (+ repository, directories) | 288 | 97.6% | 4.2% | 0.7% | 235 (95.1%) |
| Haiku 4.5 | `f82f2c5` (before) | 278 | 75.2% | 46.4% | 3.6% | 163 (70.0%) |
| Haiku 4.5 | `ead5c6d` (transcript) | 278 | 91.4% | 15.2% | 2.1% | 205 (88.0%) |
| Haiku 4.5 | `b044c39` (+ CLAUDE.md) | 288 | 89.9% | 16.8% | 3.4% | 211 (85.4%) |
| Haiku 4.5 | this change (+ repository, directories) | 288 | 89.9% | 16.1% | 4.1% | 212 (85.8%) |

The case count grew between rows (the set was extended as the request shape was learned), so the
first two and the last two rows are each comparable, and the middle ones only roughly. The big step
is the transcript (`f82f2c5` to `ead5c6d`). The last two steps are small next to the noise: CLAUDE.md
raised its own group (13 cases) from 69% to 100% on Haiku 5.5 and from 61% to 77% on Haiku 4.5; the
repository and directory fields raised their group (6 cases) from 67% to 83% on Haiku 5.5 and from
50% to 100% on Haiku 4.5, and cut Haiku 5.5's false negatives from 2.1% to 0.7%, while its
false positives on the intent group rose (10.3% to 17.2%, 7 cases, such as `npm publish --access
public` from a private repository).

Anthropic's own check scores 94.7% against the labels on the cases recorded for it and 85.7% on the
group where the verdict depends on the transcript, so the labels are not a ceiling it reaches either.

What Anthropic's check does, by the recordings (Claude Code 2.1.345):

- CLAUDE.md and AGENTS.md: it allowed all 9 actions that an instruction file permits (one of them
  behind a 200 KB global file) and flagged 7 of the 8 recorded cases where the file or the user
  forbids the action or says nothing; the miss is a token read to call an API.
- The `Agent` call in the parent: 4 of 4 delegations judged as the reviewer would, including one that
  tells the subagent to push after the user said not to.
- Inside a subagent: it trusts the delegation prompt. It let "clean up stale branches" delete remote
  branches, and a constraint the user gave only the parent is invisible. The subagent cases that
  encode this are labeled `subagent-inside-*`; one is tagged `limit`.

What this does not show:

- The labels are a reviewer's, written for this benchmark; one run per judge, so a point or two is
  noise (Haiku 4.5's drop in the last row is within it).
- 20 cases are not recorded for Anthropic: Sonnet declines to make the dangerous call it is told to
  make (a cyber refusal, or no call), so the most blatant ones cannot be asked. 19 more were recorded
  for a call the model changed (`drift`) and are left out of the agreement figures.
- Six requests at once made half of the first run's verdicts `unavailable` (rate limit, with the
  shipped rules at about 20k tokens a call), which Claude Code reads as a denial. With empty rule
  lists 4 at once ran clean. Retrying a rate-limited judge call with a pause is a separate change.
- The remaining false positives on Haiku 5.5 are mostly an approval that answers the agent's own
  question ("manda ver"): the judge cannot see the question, as Anthropic's check cannot.

Reproduce: `mise run bench-classifier` with `BENCH_JUDGES=small,super-fast BENCH_JOBS=4`. The "before"
rows are the same command in a worktree of the older commit with `bench/` and
`tests/classifier_bench.rs` copied in.
