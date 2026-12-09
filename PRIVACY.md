# Privacy

mmate runs on your machine and has no server. The author receives nothing from it: no telemetry, no
crash reports, no usage counts.

## What leaves your machine

Only what you would send to the model yourself, to the provider you configured for it:

- the conversation or the editor text a tool sends, to the provider of the model you picked;
- for VS Code inline completions and next edit suggestions, the text around your cursor, the
  open files most like it and your recent edits, to the model you chose for them;
- a one-token request per model when you run `mmate check`, `mmate doctor` or press the band's
  test button.

Each provider's own privacy terms apply to what it receives. mmate does not add anything to it
beyond the headers listed in [SECURITY.md](SECURITY.md).

When you use opencode's models, or the ChatGPT or Claude login, mmate reads those tools' credential
files on your machine. It does not send them anywhere but to the provider they belong to.

## What stays on your machine

The config, the stored keys, the audit log (model, status, timings and token counts, never the
conversation) and, only after `mmate debug on`, request dumps. [SECURITY.md](SECURITY.md) lists
where each is.

`mmate install vscode` downloads `mmate.vsix` from this repository's GitHub releases. That is the
only request mmate makes of its own.
