# ADR 0028: A gateway's failure is told to the harness as a 503

Status: accepted (2026-12-17). Fixes [#21](https://github.com/felipecrs/mmate/issues/21).

## Context

A gateway in front of a vendor answers a vendor that is down with a status of its own. The report of #21 is a
424 Failed Dependency whose body wraps the vendor's 503 (`"vendor_status_code": 503`). mmate passed the status on, and
Claude Code ended the turn with "Invalid request" instead of waiting and trying again.

## Evidence

Claude Code 2.1.349 against a scripted Messages server that fails the first two calls and then answers, run with
`claude -p`, the status being the only variable:

| Status of the first two calls | Claude Code |
|---|---|
| 503, 529 | retried, answered after the third call |
| 424, 425, 423, 421, 499 | the turn ends with `API Error: <status>`, one call |
| 402 | the turn ends (right: quota does not come back) |
| 424 with `x-should-retry: true` | retried |
| 503 with `x-should-retry: false` | the turn ends |

So the harness retries 408, 409, 429 and 5xx (and what a header says) and takes anything else as an answer. Through
mmate with the change, the same three calls end with the answer for 424, 425 and 499, and the audit log keeps the
gateway's own status (`424 424 200`).

## Decision

The router tells a 421, 423, 424, 425 or 499 as a 503, in one place (`retryable`, on every `/v1/messages` reply, before
the fallback chain looks at it), so a model's `fallback` also takes over. The status the provider sent stays in the audit
log and in an `x-mmate-upstream-status` header, and the body is unchanged.

A header (`x-should-retry: true`) would keep the status, and Claude Code honours it (table, tried with an API key,
not with a subscription login). It is Anthropic's SDK convention, not measured for Codex or Copilot CLI, while a 503
is what the failure is to every harness.

## Consequences

- A gateway that wraps a refusal of its vendor (`detail.vendor_status_code` 400 to 499, not 408, 409 or 429) is left
  alone: retrying a wrong key ten times only delays the error. Only the wrapper this report shows is read; another
  gateway's wrapper with a refusal in it is retried until Claude Code gives up (about five minutes).
- The list is the statuses seen or documented as "the dependency failed". A status it lacks is passed on as before; add it
  to `GATEWAY_FAILURES` with a probe like the one above.

## Addendum, 2026-12-31: Codex's passed-through requests

Codex's request to a model on a Responses provider is passed through, and its reply had skipped `retryable`. It goes
through it now, so a 421, 423, 424, 425 or 499 reaches Codex as a 503 and the model's `fallback` takes over. This holds
in `native` mode and for a model with no `fallback` list too. The rule for a vendor's refusal is the same, and the audit
log keeps the gateway's status. How Codex itself retries these statuses was not measured.
