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
reached it. One that was not has no verdicts to give, whatever the request:

- Every `safeguard_results` is taken out of its replies, wherever it is, except inside a tool's own input. This
  holds for requests that carry no `safeguards` too, and for token counts.
- With `autoMode`, on a request that carries `safeguards`, the router's judge fills them in, as for a translated
  API.

A provider that was asked (the Claude login, or a config that keeps both) is left alone: its verdicts are trusted.

The reply is read the way the client reads it, so that the judge and the client never see two different ones. What
Claude Code 2.1.358 does with a reply, seen against stand-ins:

| The provider sends | Claude Code |
|---|---|
| verdicts in `message_delta.delta`, also one before the tool call | takes them |
| verdicts in `message_start`, beside `delta`, or on a block's or message's stop | ignores them and asks its own classifier |
| verdicts that leave a call out | refuses that call |
| a stream that ends in an error after a tool call, before its verdict | refuses that call |
| a `content_block_*` event with no `event:` line, or under another name | ignores the event |
| a JSON body for a streamed request | asks again without streaming |
| a byte order mark before every line | reads the lines |
| U+2028 or U+0085 for line breaks | does not split on them |

A JSON body for a streamed request is read as JSON, or its verdicts would pass as lines that are not events.

So the judge is given only events that carry their own name, and the others are passed on to nobody: else a
provider could pad a call's input with deltas the client skips, until the judge reads another command.

What cannot be read is an error, not passed on ([ADR 0021](0021-a-broken-reply-is-an-error-not-a-short-answer.md)):
a compressed reply (the provider is asked for `accept-encoding: identity`), an event that is not JSON, a tool call with no `message_delta` to carry its verdict, input
for a block that has stopped, content after the verdicts went out. A call whose input is not JSON is `unavailable` without asking the judge, on every
API, and of two calls with one id the refusal stands.

Without a judge, a reply is parsed only where its bytes can spell the key: `safeguard_results` itself, or a
`\u00` escape, which every other spelling of it needs. All else goes on unparsed, whether or not it is JSON.

## Consequences

- A text event goes on as soon as its blank line is in, and a client acts on none before that, so nothing is
  delayed. With a judge, the `message_delta` and what follows it wait for the verdicts.
- A reply that is not streamed is passed on once the whole of it is in, to be checked. A client cannot use half a
  JSON body, but a provider that sends whitespace to keep such a request open no longer reaches the client with it.
- A provider that compresses although asked not to now fails every request, not only reviewed ones.
- A Claude model behind a provider of yours is judged by `autoMode`'s model, not reviewed by Anthropic, unless
  that provider is sent the field.
- The list above is one version of Claude Code. A later one that reads verdicts from somewhere else still finds
  none of the provider's: all are removed. One that acts on events under other names would get none from here.
