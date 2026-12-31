# Privacy

mmate runs on your machine and has no server. The author receives nothing from it: no telemetry, no
crash reports, no usage counts.

## What leaves your machine

Only what you would send to the model yourself, to the provider you configured for it:

- the conversation or the editor text a harness sends, to the provider of the model you chose;
- for VS Code inline completions and next edit suggestions, the text around your cursor, the
  open files most like it and your recent edits, to the model you chose for them, except from
  [files that hold secrets](https://mmate.felipecrs.com/harnesses/vscode/#files-left-out);
- a short request per model when you run `mmate check` or `mmate doctor --models`, or press the
  band's Check button;
- if you turn on the
  [Antigravity tools](https://mmate.felipecrs.com/guides/antigravity-subagent/), the task a harness
  hands to `agy`, with a line telling it to stay read-only where it must, and what `agy` reads in your
  project for it, to Google through your Antigravity account.

Each provider's own privacy terms apply to what it receives. mmate does not add anything to it
beyond the headers listed in the
[security model](https://mmate.felipecrs.com/concepts/security/#what-a-provider-receives).

When you use opencode's models, or the ChatGPT or Claude login, mmate reads those harnesses' credentials
on your machine, and copies opencode's keys into your OS keychain (or its own credentials file,
where there is none) while opencode's models are on. It sends each only to the provider it belongs to.

## What stays on your machine

The config, the stored keys, the audit log (model, status, timings and token counts, never the
conversation) and, only after `mmate debug on`, request dumps. The
[security model](https://mmate.felipecrs.com/concepts/security/) lists where each is.

## Requests mmate makes of its own

None of them goes to the author, and none carries your conversations:

- `mmate install vscode`, `install claude-vscode` and `setup` download `mmate.vsix` from this
  repository's GitHub releases.
- When the Claude or ChatGPT login is about to expire, mmate renews it the way those harnesses do: it
  runs `claude -p` or `codex exec` once with a one-word prompt, which sends that prompt to Anthropic
  or OpenAI on your login.
