# Tool call benchmark

How well a model makes Claude Code's own tool calls (`Read`, `Edit`, `Write`, `Grep`, `Glob`, `Bash`,
`PowerShell`), when the router puts it behind Claude Code. It answers three questions the unit tests
cannot: does the model send arguments that fit the tool's schema, does it make the call the user asked
for, and does an `Edit` it writes apply to the file it read.

Each case is one request: the system prompt, the tools and the environment message your own Claude Code
sends (the folder, the user name and the home folder made neutral), a short conversation (often with a
file the agent already read, numbered the way Claude Code numbers it), and the model's next reply. The grader is plain code, with no judge model, so a run costs only the requests.

## Run it

```powershell
$env:BENCH_MODELS = "opencode/opencode-go/glm-5.3-flash"   # handles of your config, see `mmate models`
mise run bench-toolcalls
```

`BENCH_MAX_REQUESTS` (default 60) caps the requests per model. What a model answered is kept in
`results/<model>.json`, keyed by the case, the model and the Claude Code version, so a second run asks
only for new or changed cases and a limit that stops a run loses nothing. `BENCH_FILTER` takes a case id
or tag, `BENCH_JOBS` (default 2) the requests in flight, `BENCH_FORCE=1` asks again.

To try a setting before it is built into mmate, name a model as `openrouter/<id>` (it goes through OpenRouter
with the key `mmate auth add openrouter` stored) and give `BENCH_PROVIDER` the JSON to merge into that
provider, with `BENCH_VARIANT` a name that keeps the records apart (`results/<variant>/`):

```powershell
$env:BENCH_PROVIDER = '{"body":{"temperature":0.2}}'; $env:BENCH_VARIANT = "temp-0.2"
```

A run stops at the first failure every later request would share: the provider's limit (HTTP 429), a
refused login, a model that does not exist. Plain request errors are printed and not recorded.

`capture.mjs` records the tools and system prompt of the Claude Code on your PATH into
`bench/toolcalls/.capture/` by answering one request from a stub server. It is git-ignored: it holds
Anthropic's text. `claude -p` sends the Agent SDK's system prompt, not the interactive one; the tools are
the same.

## What it costs

Every request carries Claude Code's tools and system prompt, about 15 000 tokens, which a provider that
caches bills at a fraction after the first. The 48 cases are 48 requests per model. On OpenCode Go
(estimates by [its Go page](https://opencode.ai/console/go), per model, for its typical cached request):

| Model | Go requests per 5 hours | 48 requests are about |
|---|---|---|
| `glm-5.3-flash` | 6 320 | 0.15% of a month |
| `deepseek-v4-pro` | 1 040 | 1% |
| `glm-5.3` | 198 | 5% |
| `kimi-k3` | 98 | 10%, and half a 5-hour window |

The free `opencode/*-free` models share one small daily limit; others train on your requests, which your
account has to allow first.

## Cases

`cases/*.json`, each:

```jsonc
{
  "id": "edit-markdown-title",
  "why": "The Read result prefixes line numbers; the old_string must not include them.",
  "tags": ["edit"],
  "turns": [
    { "user": "rename the title in README.md to demo-service" },
    { "read": "README.md" }                    // the agent read a fixture, numbered like Claude Code does
  ],
  "expect": {
    "calls": [{ "tool": "Edit", "input": { "file_path": "{cwd}/README.md" } }],
    "files": { "README.md": { "contains": ["# demo-service"] } }
  },
  "golden": [{ "name": "Edit", "input": { … } }]   // a reply that passes, where the wants do not say it
}
```

- A turn is `{"user"}`, `{"read": path}` or `{"assistant", "calls": [{name, input, result, error}]}`; a
  result of `@read:path` is that fixture numbered. The last turn leaves the model to answer.
  `{cwd}` is the folder Claude Code reported; `fixtures.json` holds the files.
- `expect.none` wants an answer without a call. `expect.calls` lists the calls the reply must hold, in any
  order; read-only extras (`Read`, `Grep`, `Glob`) are fine. `tool` is a name or a list, and `shell` is
  `Bash` or `PowerShell`. An `input` field is a value, a list of acceptable values, or `~text` for
  "contains, in any case". Paths compare without regard to the slash.
- `expect.files` is checked after the reply's edits are done to the fixture, as Claude Code would, and
  only for a file the reply wrote. An `Edit` fails the case when its `old_string` is not in the file (the
  usual cause is the line number a Read result puts in front), is in it twice without `replace_all`, or
  the file was never read.
- Tags group the report: `read`, `search`, `edit`, `write`, `shell`, `parallel`, `no-call`, `recover`,
  `schema`, `depend`, `whitespace`, `unicode`, `convention`, `absolute-path`.

`cargo test --test toolcall_bench` checks the cases, the grader and the pipeline (a scripted model through
the router, including a call left in the text) and that every case can be passed.

## Reading a result

| Kind | Meaning |
|---|---|
| pass | The calls the case wants |
| wrong | Valid calls, but not those (or an edit that would fail) |
| looked first | Only reads and searches where an action was wanted: careful, but not the next step |
| invalid | An unknown tool, or arguments that break the tool's schema |
| leaked | The call came as text; the router refuses it so the harness retries |
| no call | Words where a call was wanted |

A command run after the wanted calls to check the work (a build, the tests) passes with a note; an
unrequested `Edit` or `Write` does not.

A model that fails a case a stronger one passes is the model. A case no model passes is the case: fix it.
Whether a failure is the model or mmate's translation shows in the same case on a model that speaks the
Anthropic API natively (`claude-haiku-5-5`, `minimax-m3`, the `qwen` ones, on Go) against one behind the
`openai` API.

## Results

Recorded in `results/`, one run of the 48 cases per model, through the router on 2026-12-13 (Claude Code
2.1.346). The models other than the control go through OpenRouter, unpinned, so which host served a call
can differ. The whole sweep cost under a dollar by token counts.

| Model | Pass | Wrong | Looked first | No call | Invalid or leaked |
|---|---|---|---|---|---|
| GLM-5.3 | 48 (100%) | 0 | 0 | 0 | 0 |
| Claude Haiku 5.5 (control, Anthropic API) | 46 (96%) | 0 | 2 | 0 | 0 |
| GLM-5.3-Flash | 46 (96%) | 0 | 2 | 0 | 0 |
| GLM-5.4 | 45 (94%) | 1 | 2 | 0 | 0 |
| DeepSeek V4 Pro | 44 (92%) | 1 | 2 | 1 | 0 |
| Kimi K3.1 Pro | 43 (90%) | 2 | 2 | 1 | 0 |
| MiniMax M3 | 41 (85%) | 3 | 4 | 0 | 0 |
| DeepSeek V4.1 Flash | 37 (77%) | 3 | 8 | 0 | 0 |

What it shows:

- **No model sent a call that broke a tool's schema, and none left a call in its text.** Across 384 replies
  the router handed every call to Claude Code intact; the differences are in what the models chose to do.
- **The gap is mostly looking before acting.** DeepSeek V4.1 Flash runs `ls`, `Grep` or `Glob` first on
  eight cases where the next step was an edit or the command the user named; MiniMax M3 and DeepSeek V4 Pro
  do it on a few. Claude Code has no way to make a model act sooner, so this costs turns, not correctness.
- **Real misses are few and specific.** Kimi K3.1 Pro starts a server through the `Skill` tool instead of a
  shell; MiniMax M3 edits a file it only searched (Claude Code refuses that edit); DeepSeek V4 Pro greps with
  `ls`. `answer-a-greeting` is partly the capture's doing: the system prompt tells a model to check its
  memory folder, and the capture has no memory index, so a model that obeys reads the folder on "hi".

One run moves by a case or two (Claude Haiku 5.5 scored 45, 44, 46, 46 over four runs), so a gap of a few
points between two models is not a finding; ask again (`BENCH_FORCE=1`) before believing a single case.
A model that fails a case the control passes fails it for a reason the case did not put there.

## Does a setting help?

Two settings tried through `BENCH_PROVIDER` on the two weakest models, with GLM-5.3-Flash as the model that
should not move. Passes out of the first 48 cases (the baseline is four runs, each setting two) and out of the
15 cases tagged `heldout`, which were written after the instruction and never shown to it (three runs each,
the mean):

| Model | 48: as is | 48: temperature 0.2 | 48: instruction | 15: as is | 15: temperature 0.2 | 15: instruction | 15: both |
|---|---|---|---|---|---|---|---|
| DeepSeek V4.1 Flash | 39.0 | 39.5 | 44.0 | 9.3 | 9.0 | 11.0 | 12.0 |
| MiniMax M3 | 40.8 | 44.0 | 42.5 | 12.3 | 13.3 | 12.7 | 14.0 |
| GLM-5.3-Flash | 45.5 | | 47.0 | 12.3 | 13.3 | 12.7 | 12.3 |

The instruction is one paragraph put after the first line of Claude Code's system prompt:

> Act directly. When the user names the file, the change or the command, make that tool call now instead of
> exploring first. Read a file only when you need its contents, and always before you edit it.

- **DeepSeek V4.1 Flash takes the instruction** (+5 of 48, +1.7 of 15, +2.7 with temperature 0.2 too, every run
  of the combination above its best run as is). Temperature alone does nothing for it.
- **MiniMax M3 takes the lower temperature** (+3 of 48, +1 of 15), and the instruction adds little. A single
  run of MiniMax M3 moves by four cases, so its gains are inside the noise.
- **GLM-5.3-Flash does not move** either way: nothing lost, nothing gained.
- **The gain is fewer first looks, not fewer wrong calls.** What each setting removes is the `ls`, `Glob` or
  `Read` that comes before the command the user named. That costs a turn, and the benchmark scores only
  the first reply, so it cannot say how much a turn saved is worth in a whole task.
- **Read the 48 as optimistic.** The instruction was written after seeing those failures; the 15 are the fair
  measure, and four of them (a rename that takes two edits, `make -C bin clean`, a lockfile check, a script
  with no entry point) failed for every model for the case's own sake and were corrected after the first pass.

The setting is now a field, `instructions` ([ADR 0024](../../docs/adr/0024-a-model-can-be-told-how-to-use-the-tools.md)),
and last in the system prompt it gave: DeepSeek V4.1 Flash 42, 42, 42 of 48 and 11, 10, 10 of 15; MiniMax M3 44, 45
and 13, 13; GLM-5.3-Flash 48, 45 and 14, 13. Try one with `BENCH_PROVIDER='{"instructions":"..."}'`.
