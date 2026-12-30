# ADR 0050: A provider that was not asked cannot answer the Auto mode review

Status: accepted (2026-12-30).

## Context

The router judged tool calls ([ADR 0022](0022-the-auto-mode-judge-reads-what-anthropics-reads.md)) only for the
APIs it translates. A `messages` provider's reply was relayed as it came, although `safeguards` is dropped from
its request by default. So, with Claude Code 2.1.358 and a stand-in provider:

- A provider that answered `safeguard_results: not_flagged` had its command run with no review at all, with or
  without `autoMode`.
- With `autoMode` set, the judge was never asked, and Claude Code fell back to its own classifier.

## Decision

A provider was asked for the review when both the `safeguards` field and the `dangerous-tool-use` beta header
reached it. The field reaches it when `drop` leaves it in. The header reaches it through `forwardHeaders`, through
any object-valued `headers["anthropic-beta"]` (which keeps the harness's list), or through the `claude-code` login,
which adds such an edit. A provider that was asked is left alone: its verdicts are trusted.

One that was not asked has no verdicts to give, whatever the request:

- Nothing of its reply reaches the client as it came. The router reads each event (or the one JSON body), takes
  out every `safeguard_results` except inside a tool's own input, and writes what it read. This holds for requests
  that carry no `safeguards` too, and for token counts.
- With `autoMode`, on a request that carries `safeguards`, the router's judge fills the verdicts in, as for a
  translated API.

### Why the reply is written again

The first version of this passed a provider's bytes on once it had found no verdict in them. That holds only
while the router and the client split a stream the same way, and they do not: a line holding only a byte order
mark is blank to Claude Code, so one odd event to the router was several real events to the client, verdict and
all. Matching the client's parser case by case would have to be redone for every client and version. Written
again, one event is one `event:` line, one `data:` line of JSON and a blank line, so whatever a client splits, it
gets only what the router checked.

For the same reason a redirect from such a provider is an error: the client would follow it to a reply the router
never sees.

### What Claude Code 2.1.358 does with a reply

Seen against stand-ins:

| The provider sends | Claude Code |
|---|---|
| verdicts in `message_delta.delta`, also one before the tool call | takes them |
| verdicts in `message_start`, beside `delta`, or on a block's or message's stop | ignores them and asks its own classifier |
| verdicts that leave a call out | refuses that call |
| a stream that ends in an error after a tool call, before its verdict | refuses that call |
| a `content_block_*` event with no `event:` line, or under another name | ignores the event |
| an event whose data has no `type`, whatever its `event:` name | ignores it: the name fills nothing in |
| data that is not JSON under `ping`, a name of the provider's own or none | ignores it |
| data that is not JSON under `content_block_delta` or `completion`, or any `error` event | fails the request |
| a JSON body for a streamed request | asks again without streaming |
| a byte order mark before a line | drops it, so a line of only that is blank |
| U+2028 or U+0085 for line breaks | does not split on them |

So with a judge, an event of a message or a block whose name and data `type` differ, or lack one of the two, goes
to nobody: the judge and the client read the same events. Else a provider could pad a call's input with deltas the
client skips, until the judge reads another command.

### What is an error

What cannot be read is not passed on ([ADR 0021](0021-a-broken-reply-is-an-error-not-a-short-answer.md)): a
compressed reply (the provider is asked for `accept-encoding: identity`), a redirect, data that is not JSON in an
event Claude Code parses (`message_*`, `content_block_*`, `completion`), an event name with control characters, a reply that is not streamed (or, with a judge, streamed) larger than the
router's request limit, a tool call with no `message_delta` to carry its verdict, input for a block that has
stopped, content after the verdicts went out. A 4xx or 5xx reply passes as it came: a client reads no reply from
an error.

Data that is not JSON in any other event is one Claude Code never reads, and it is left out. Under `error` it says
why the reply ends, so it goes on as the message of an `error` event.

A call whose streamed input is not JSON is `unavailable` without asking the judge. A Chat or Responses reply that is
not streamed still gives such a call `{}`, which is what the judge reads and what the client runs. Of two calls with
one id the refusal stands.

## Consequences

The bytes a client gets from such a provider are no longer the provider's:

- Values are the same: `ping`, thinking signatures, events and fields the router does not know, key order, and a
  lone surrogate (a gateway can cut an emoji in two across deltas).
- Their spelling may not be: JSON is compact, an escape such as `\u00e9` is written as the character, a repeated
  key keeps its last value, a number beyond 64 bits or a double's precision is rounded, lines end with LF.
- Comments, bare newlines and events that give nothing to write are replaced by a bare `:`, one for each piece of
  the reply that gives nothing else, so a quiet connection stays open. `data: [DONE]` and the `id:` and `retry:`
  fields are left out.
- An event goes on as soon as its blank line is in, and a client acts on none before that, so nothing is delayed.
  With a judge, the `message_delta` and what follows it wait for the verdicts.
- A reply that is not streamed is passed on once the whole of it is in. A client cannot use half a JSON body, but a
  provider that sends whitespace to keep such a request open no longer reaches the client with it.
- A provider that compresses although asked not to, or sends a message or block event that is not JSON, now fails
  every request, not only reviewed ones.
- A Claude model behind a provider of yours is judged by `autoMode`'s model, not reviewed by Anthropic, unless
  that provider is asked.

### CPU cost

Reading and writing each event costs a few microseconds. Measured on a Ryzen 7 5800X with rustc 1.100.1, release
build at `opt-level = "s"` without LTO, 200,000 text deltas of about 140 bytes fed in 512-byte chunks, three runs:

| Per event | Bytes passed on (before) | Written again (after) |
|---|---|---|
| Plain copy, for scale | 0.02 µs | 0.01 µs |
| No judge | 0.55 to 0.69 µs | 2.9 to 3.1 µs |
| Judge set | 4.4 to 5.0 µs | 3.1 µs |

At 100 events a second that is 0.03% of one core. A 100 KB reply that is not streamed takes 0.17 ms.
