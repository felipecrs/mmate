# Whole tasks through Claude Code

`bench/toolcalls` asks a model for the next reply of one situation. This runs the real Claude Code, through
the router, on small projects whose tests fail until the model fixes them, and counts what it takes: whether
the tests pass at the end, the turns, the seconds and the tokens. It is the measure for anything that is
about a whole session, such as a setting that should save turns or time.

```powershell
$env:BENCH_MODEL = "openrouter/deepseek/deepseek-v4.1-flash"   # or a handle of your config, see `mmate models`
mise run bench-tasks
```

It needs `claude` and `node` on the `PATH`. `openrouter/<id>` is that model on OpenRouter with the key
`mmate auth add openrouter` stored. The router runs inside the test on a private port with the audit log off:
your own router, state and sessions are not touched. Claude Code runs with `dontAsk` and may read and edit
files and run `node --test` and `npm test`, nothing else, in a folder made for the run at the root of the
drive, so no instructions file of a parent folder reaches it.

| Variable | Meaning |
|---|---|
| `BENCH_REPEATS` | Times each task is run (default 1). A rerun asks only the runs it has no record of. |
| `BENCH_MAX_RUNS` | A cap on the runs of one invocation (default 12). |
| `BENCH_TASKS` | Only tasks whose id contains this. |
| `BENCH_PROVIDER` | JSON merged into the OpenRouter provider: `{"instructions":"..."}`, `{"body":{...}}`. |
| `BENCH_VARIANT` | Where the records go, `results/<variant>/`. A setting needs its own name: the records do not know the setting. |

Each task is in `tasks.json`: the files the model finds, a prompt, and a solution that is never shown to the
model. The self-test proves each task fails before and passes with its solution, and that the solution leaves
the test files alone. A run counts as done when `node --test` passes and the test files are as they were.
One run of a task moves by a turn or two and by seconds that depend on the host OpenRouter picks, so
repeat before believing a difference.

## What it showed (2026-12-13)

Six tasks, run through the router to OpenRouter's default host for each model. The records are in `results/<variant>/`.

| Model and setting | Done | Turns | Seconds (mean) | Output tokens |
|---|---|---|---|---|
| DeepSeek V4.1 Flash, as is (24 runs) | 24 | 8.4 | 9 | 1,054 |
| DeepSeek V4.1 Flash, `instructions` (24) | 24 | 8.1 | 9 | 1,103 |
| MiniMax M3, as is (24) | 24 | 8.3 | 13 | 1,138 |
| MiniMax M3, `instructions` (24) | 24 | 8.2 | 14 | 1,254 |
| GLM-5.3, default effort (12) | 12 | 7.3 | 16 | 1,159 |
| GLM-5.3, `reasoning.effort` low (12) | 12 | 6.8 | 8 | 440 |

- The `instructions` text ([ADR 0024](../../docs/adr/0024-a-model-can-be-told-how-to-use-the-tools.md)) changed nothing
  here, though it lifted the first-reply benchmark.
- Low effort cut GLM-5.3's mean time by half (the median by a quarter) and its output by 62%, with the same
  tasks done.
- Every task was done in every run, so the tasks are too easy to tell models of different strength apart, and
  say nothing about harder work. A harder set is the next thing to write.

