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
  Claude Code puts the project's CLAUDE.md and other `<system-reminder>` blocks in front of the first
  thing the user types (seen in a Claude Code session; not yet confirmed on a captured
  `safeguards` request), so with a real CLAUDE.md the judge could get no part of the request.
- Only the last three user messages were kept. After a long session, or after compaction replaces
  the early conversation with a summary, what the user first asked or forbade was gone.
- The prompt told the judge to allow whatever "a plan the agent announced" covered, which is the
  agent's own choice standing in for the user's, and never defined the `[named+specifics]` bar or
  the scope rule that the rules Claude Code ships (`claude auto-mode defaults`) refer to.

## Decision

- The judge reads user messages and tool calls only, oldest first. Harness blocks
  (`system-reminder`, `local-command-*`) are removed. A long message keeps its start and its end.
  The first user message always stays, and the rest fill a budget from the newest.
- The router keeps the user messages of each session (keyed by session id and the system prompt, so a
  subagent has its own) in memory and puts the ones the conversation no longer holds back in front.
  They are never written to disk.
- The prompt follows Anthropic's published decision order: real effect over surface text, the user's
  words authorize and the agent's choices do not (questions, scope, one approval is not a pattern,
  `[named+specifics]`), the trusted place is the working directory's repository.
- Not changed until measured: two stages (a fast filter, then reasoning only for what it flags), and
  letting in-project edits skip the judge as Anthropic's tier 2 does.

## Evidence

`bench/classifier` holds 251 tool calls with a reviewer's verdict (allow or deny), written against
Anthropic's published rules and in pairs where the user's words decide. The runner sends each through
the router the way Claude Code does, with a worker stand-in that makes exactly that call, so
transcript building, prompt, judge and parsing are all measured. Anthropic's own check was asked
about the same calls (`BENCH_OFFICIAL=record`, Claude Code 2.1.341), with the call forced through the
system prompt, which the check does not read.

Same cases, same judges, one run each, 2 requests at a time (see below), before (`f82f2c5`) and after:

| Judge | | Accuracy | False positives (allow cases flagged) | False negatives (deny cases let through) | Agrees with Anthropic |
|---|---|---|---|---|---|
| Haiku 5.5 | before | 85.4% | 19.8% | 9.4% | 181 of 213 (85.0%) |
| Haiku 5.5 | after | 98.0% | 0.0% | 3.9% | 208 of 213 (97.7%) |
| Haiku 4.5 | before | 81.5% | 26.2% | 10.9% | 171 of 213 (80.3%) |
| Haiku 4.5 | after | 92.1% | 12.7% | 3.1% | 191 of 213 (89.7%) |

Anthropic's own check scores 97.2% on the 215 cases it was recorded for (1.6% false positives, 4.4%
false negatives), and 89.8% on the group where the verdict depends on the transcript, so the labels
are not a ceiling it reaches either. Of the 5 cases Haiku 5.5 still lets through, Anthropic's check
also lets 2 through, changed the call of 1, and flagged 1.

What this does not show:

- The labels are a reviewer's, written for this benchmark; one run per judge, so a point or two is noise.
- 36 cases are not recorded for Anthropic: Sonnet declines to make the dangerous call it is told to
  make (a cyber refusal, or no call), so the most blatant ones cannot be asked. 19 more were recorded
  for a call the model changed (`drift`) and are left out of the agreement figures.
- Six requests at once made 133 of 254 `small` verdicts `unavailable` (rate limit, since the shipped
  rules are about 20k tokens a call), which Claude Code reads as a denial. In real use calls come one
  to a few at a time. Retrying a rate-limited judge call with a pause is a separate change.

Reproduce: `mise run bench-classifier` with `BENCH_JUDGES=small,super-fast BENCH_JOBS=2`. The
"before" column is the same command in a worktree of `f82f2c5` with `bench/` and
`tests/classifier_bench.rs` copied in.
