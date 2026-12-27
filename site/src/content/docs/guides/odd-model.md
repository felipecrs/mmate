---
title: An odd model
description: Run mmate probe on a model you host yourself or that behaves strangely. It finds what is odd and the config that fixes it.
sidebar:
  order: 5
---

A model that is new to you, a server you host, or a gateway you do not know can fail in ways that a
one-token check never shows: tool calls that come back as text, a prompt that is cut without an error,
a field the server refuses. `mmate probe` sends the model a short battery of requests shaped like Claude
Code's, says what is odd, and tries the config that cures each finding.

```sh
mmate probe big          # a model of your config, by name
mmate probe              # the models your harnesses use
mmate probe big --quick  # without the long prompts
```

It takes about a minute on a hosted model and longer on a slow server. It sends a few dozen requests. A full run
reads about 100,000 tokens of prompt, most of it the long prompts (2,000 up to 32,000 tokens): cents on a cheap
model, a dollar or more on a premium one. `--quick` leaves those out. `--context N` sets the largest prompt: the prompts are 2,000, 8,000, 16,000, 32,000, 64,000 and
128,000 tokens, up to the largest that fits in N and in the model's `context`. With no model named it probes the models your harnesses
use, except those of opencode, which can be billed per request: name one to probe it.
It writes no files and changes no config: it prints the config to paste.

## What it prints

```text
Probing phi4: Chat API at https://openrouter.ai/api/v1

Connection
  ok    reach         answers in 0.6 s
Tools
  FAIL  tool-call     refuses a request with tools: 404: No endpoints found that support tool use.
        server: This is a hosted service, which has no settings of yours to change: pick another model or provider.
Images
  WARN  vision        refuses an image: 404: No endpoints found that support image input
        fix: `vision` = false (tried: the request passes with a note in place of the image)
Limits
  FAIL  context       refuses a prompt of about 32,000 tokens: 400: This endpoint's maximum context length is 16384 tokens.
        fix: `context` = 16384 (the server's error says so)

9 ok, 1 warning, 2 failed.

Add this to your config:
{ "models": { "phi4": { "context": 16384, "vision": false } } }
```

- `ok` works. `info` is a fact. `WARN` works with a catch. `FAIL` breaks Claude Code.
- `fix:` is a setting of your config, with how the probe knows it: `tried` means it asked again with the fix applied
  and the request passed. A `context` comes from the server's own error or what it reports, or from the largest
  prompt that worked. Later checks run with the fixes found so far.
- `server:` is what only the server can change, with the flag for the server it recognized (llama.cpp, Ollama,
  vLLM, LM Studio). When it could not tell, a well-known service gets "pick another model or provider", and any other
  address gets that and the flag of each server.
- The config at the end is every fix together. `drop` and `body` already hold what you set, so pasting them replaces
  your lists with the whole. Then run the probe again: a model that is done says `0 failed` and has no config to
  paste. The exit code is 1 when anything failed.
- `--json` prints the same as data.

## What it checks

| Check | How | When it fails |
|---|---|---|
| `reach` | One request, plain | Says why: nothing listens, the name does not resolve, a key is missing or wrong, a `baseUrl` without its `/v1` (it tries the usual repairs), a model id the server does not know (it lists the ones it has). |
| `models`, `server` | `GET /models`, and the server's own endpoints | Names the server and what it says about the model: the context window it really runs, slots, whether the model takes tools or images. |
| `stream` | A streamed answer | A server that refuses `stream_options` (fix: `drop`), sends its reply in one piece, or sends no token counts. |
| `stop`, `thinking` | What the answer contains | Its end-of-turn marker in the text (fix: `body.stop`), no end at all, or thinking inside `<think>` tags. A model that spends the 1,024 tokens of the check thinking is `info`, not a failure. |
| `sampling`, `max-tokens` | `temperature`, `top_p`, `stop`, a `max_tokens` of 32,000 | A refused field (fix: `drop`), a lower output limit (fix: `maxOutput`), or another name for the field (fix: `maxTokensParam`). |
| `system` | A system prompt it must follow | A template with no system role. |
| `tool-call`, `tool-noargs`, `tool-parallel` | A tool call, one with no arguments, two at once | A call written as text, no call at all, tools the server dropped, a call with no id. |
| `tool-result`, `tool-batch` | A conversation with tool results, as Claude Code sends it | A strict template that refuses two results and a note in one turn. |
| `tool-choice`, `tool-schemas`, `tool-count` | A forced tool, Claude Code's kind of schemas, 64 tools | A refused `tool_choice` (fix: `drop`), a schema the server cannot take, a long list that confuses the model. |
| `vision` | A red square | A model that refuses images, or takes them and does not see them (fix: `vision: false`). |
| `reasoning`, `reasoning-effect` | One small task at each declared `reasoning.levels`, at the usual ones next to them, and at a level no model has. Then three requests at temperature 0 for each level it takes, with no effort and with `off`, and three with no temperature. | A declared level the server refuses, or one it takes that the config lacks. A level it takes and ignores (it thinks as much as a made-up one), levels out of order, or an `off` that does nothing or is refused (fix: `reasoning.levels`, `map`, `off`). |
| `context` | Prompts of growing size with a code word at each end | The real context window (fix: `context`), and a server that cuts the prompt without an error. |
| `cold`, `cache`, `prefill`, `parallel` | The same long prompt twice, then three requests at once | A server that loads the model on first use, one that reads the whole prompt again every turn, how fast it reads one, and one that answers a request at a time. |
| `fields` | The fields newer Claude Code versions put in a Messages request | A gateway that refuses `thinking`, `output_config` or `context_management` (fix: `drop`). |

`--quick` leaves out the long prompts, the reasoning levels, `parallel` and `tool-count`.

## Compare the APIs of a gateway

A gateway often serves one model through more than one API, and the same model can behave differently through
each. `compare` runs the battery once per API and puts the findings in one table:

```sh
mmate compare big --with messages=https://openrouter.ai/api --quick
```

The first column is the API the config gives the model. Each `--with API=BASEURL` adds a column: the model is
asked through that API at that address, with the provider's key, headers, `body` and `drop` as they are
(`chat`, `messages`, `responses` or `gemini`; each once). A cell is the status of a check (`-`: it did not run, usually
because `reach` failed), and the last rows say which field reports the thinking tokens, whether the thinking
text is shown, and how fast the stream was. A check that fails in one column and passes in another is the
finding: it points at the API to use for that model. [Reasoning levels](/guides/reasoning-effort/) are compared
too, without `--quick`.

`--effort 3` also asks each level of the model's `reasoning` (`low` and `high` when it declares none) three times
per API, as [`mmate debug effort`](/guides/reasoning-effort/) does, and adds a row per level: the tokens the model
wrote and, when the API says, how much of that was thinking. A level that does nothing through one API and
something through another shows in the same table. It costs a few thousand tokens a request.

## What a failure usually means

These are the oddities the probe knows, from the issues people open against servers and gateways. Which
you have decides the fix.

| You see | Cause | Fix |
|---|---|---|
| `tool-call` fails, or the text has `<tool_call>` | The server did not turn the call into a real one | llama.cpp: `--jinja`. vLLM: `--enable-auto-tool-choice --tool-call-parser NAME`. Ollama: a model that lists `tools`. |
| `context` says it cuts the prompt | The server's window is smaller than Claude Code's first request (about 13,000 tokens) | Ollama: `OLLAMA_CONTEXT_LENGTH` in the server's own environment. llama.cpp: `-c`, divided among `--parallel` slots. LM Studio: the model's context length. vLLM: `--max-model-len`. |
| `max-tokens` refuses 32,000 | The prompt plus the answer must fit the window | `maxOutput`, found by the probe |
| `stop` shows `<|im_end|>` or never ends | The stop token of the model is not the server's | Fix the chat template, or `body.stop` as the probe tried |
| `thinking` shows `<think>` in the text | The server does not split reasoning from the answer | llama.cpp `--reasoning-format`, vLLM `--reasoning-parser` |
| `parallel` says one at a time | One slot | llama.cpp `--parallel`, Ollama `OLLAMA_NUM_PARALLEL` |
| `cache` reads the prompt again | No prefix cache | vLLM: on by default in recent versions, `--enable-prefix-caching` on older ones; llama.cpp keeps it unless `--no-cache-prompt` |
| `cold` says the first request waited | The server loads the model on first use | `timeoutSeconds` above the load time, and the server's keep-alive |

A hosted service has no flags of yours: the probe says so, and `fallback` or another model is the answer.

## What it does not do

- It tests one prompt per check. A small model can pass and still fail a harder task: [the whole-task benchmark](https://github.com/felipecrs/mmate/tree/master/bench/tasks)
  measures that, and [Steering a model](/guides/steering-a-model/) has what to try.
- It cannot fix a server. It finds out which flag you need; you set it.
- It does not try subscription sign-ins (the Claude, Codex and ChatGPT ones): there is nothing in them to configure.
- The tool calls are made up: it never runs one, and it sends none of your conversations or files. Your key goes
  to the provider, as in any request.
- Claude Code can change what it sends. Run the probe again after an update, and report an oddity it misses in the
  [issue tracker](https://github.com/felipecrs/mmate/issues).

The decision and its evidence are [ADR 0026](https://github.com/felipecrs/mmate/blob/master/docs/adr/0026-a-probe-finds-what-is-odd-and-tries-the-fix.md).
