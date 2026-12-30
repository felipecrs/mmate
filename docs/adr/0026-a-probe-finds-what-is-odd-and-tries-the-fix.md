# ADR 0026: A probe finds what is odd about a model and tries the fix

Status: accepted (2026-12-14).

## Context

`mmate check` sends "say ok" and reports whether it answered. That tells a user a model is reachable, and
nothing about the ways a model or server breaks Claude Code: tool calls written as text, a prompt cut
without an error, a field a strict server refuses, a `max_tokens` over the window. The user finds those
mid-session as a 400 or a model that forgets, then reads a dump (`mmate debug on`) to learn why.

A research pass over the issue trackers of llama.cpp, vLLM, Ollama, LM Studio, claude-code-router, LiteLLM,
Cline and opencode, and over the providers' own docs, listed 39 recurring oddities. The most common, with a source each:

- Tools off or mismatched on the server: llama.cpp `tools param requires --jinja flag` ([#10920](https://github.com/ggml-org/llama.cpp/issues/10920)),
  vLLM `"auto" tool choice requires --enable-auto-tool-choice and --tool-call-parser` ([docs](https://docs.vllm.ai/en/stable/features/tool_calling/)).
- A context window far below what Claude Code needs, and silent truncation (Ollama's default `num_ctx`,
  [docs](https://docs.ollama.com/context-length)); llama.cpp dividing `-c` among slots ([#11681](https://github.com/ggml-org/llama.cpp/issues/11681)).
- `max_tokens` plus the prompt over the window, and `max_tokens` against `max_completion_tokens`.
- Reasoning in `reasoning_content`, `reasoning`, or inline `<think>` ([vLLM](https://docs.vllm.ai/en/stable/features/reasoning_outputs/)).
- Strict validators that refuse `stream_options`, `temperature` or `tool_choice`; templates that refuse the `system` role or two
  `tool` messages in a row.

## Decision

`mmate probe [MODEL]...` runs a fixed battery of small requests and prints one finding per check.

- **The requests are Anthropic requests through `upstream::prepare`**, sent straight to the provider, as `mmate debug effort`
  does. A finding is about what Claude Code would get with this config, and the reply is read by the same translators
  the router uses. The provider's own error body is kept too, for the limits it names.
- **A fix is tried before it is offered.** A check that fails asks again with each candidate applied to a copy of the
  config (`drop`, `body`, `maxTokensParam`, `maxOutput`, `context`, `vision`, `baseUrl`), and keeps the first that makes the
  same request pass. A fix that cannot be tried says how it is known (`the server's error says so`). Fixes found so far apply to the checks after, so one oddity does not hide the next. What the
  config cannot cure is advice about the server, with the flag of the server it recognized (`/props`, `/api/show`,
  `/api/v0/models`) or, when it could not tell, "pick another provider" for a well-known service and every server's flag for any other address.
- **It prints the config and writes nothing.** The probe sends the user's key to the provider and never edits their files:
  the config is theirs to paste, and a second run shows it worked.
- **The prompt checks measure, not assume.** The context ladder (2,000 up to 32,000 tokens, or `--context`) puts a code word at each
  end of the prompt and compares the provider's own prompt token count with the lines sent, so a server that cuts the prompt
  without an error is found by what the model can still say. It stops before a step that would take over three minutes.
- **Not a test of quality.** One prompt per check says what is broken, not how well a model works. The whole-task benchmark
  measures that.

## Evidence

- 23 tests against a fake server that can be made odd in each way above (refused fields, a limit on `max_tokens`, no `/v1`,
  nothing listening, tool calls as text, tools dropped, a leaked stop token, `<think>` in the text, no system role, strict
  roles, a blind model, an error or a silent cut at the window, one request at a time, a buffered reply, no usage), and
  against the Messages and Responses mocks. Each test turns one oddity on and checks the finding and the config that works,
  and one applies the fix and runs the probe again to find nothing.
- Eight hosted models through OpenRouter, to look for false alarms. They found three in the probe, all fixed: a server that
  answers at once looked serial when three requests were timed against one (it now checks that the last request starts
  answering before the first one ends), a long reasoning answer looked like a model load (the writing time is now taken out),
  and advice for self-hosted servers was shown for a hosted one.
- The same runs found one fault of mmate, fixed with the probe: Llama 3.1 8B writes `null` as the arguments of a tool that takes
  none, which reached Claude Code as a tool input that is not an object. (The probe's own reader also failed on a Responses provider
  that answers in events to a request that did not stream; that was the probe's, not the router's.)
- Not tested against a real llama.cpp, Ollama, vLLM or LM Studio. Their endpoints and error texts come from their docs and issues,
  and the probe says what it did not recognize rather than guessing.

## Not done

- **Time to a first token includes the time a model spends thinking without showing it.** The prefill speed, the three-minute
  guard and `parallel` read that time, so a reasoning model shows a slow prefill. `parallel` asks twice before it warns; the speed
  is a figure to compare between runs, not a measurement of the server.

- **Tool calls written as text are not parsed into calls.** The right fix is the server's parser. A fallback for known tag
  formats (`<tool_call>`, `<function=`) would hide a server that is set up wrong, and a wrong parse runs a command the model
  did not mean. The router has since made a few formats into calls, under strict rules
  ([ADR 0018](0018-translation-never-drops-silently.md)).
- **No emulation for a missing system role, tool schema sanitizing, tool id remapping or name shortening.** Each is a request
  rewrite with its own failure cases; the probe reports the oddity, and a setting can follow when a user needs one.
- **No automatic write to the config.** See above.

## Consequences

- A new oddity is a check and a test, and its fix, when the config has one, is a `Patch`.
- The probe's findings are a sample: a server can pass them and still fail on a real session. `mmate logs` and `mmate debug on`
  stay the tools for that.
