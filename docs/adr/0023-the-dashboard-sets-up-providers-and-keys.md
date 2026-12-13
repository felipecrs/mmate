# ADR 0023: The dashboard sets up providers and keys

Status: accepted (2026-12-13).

## Context

[ADR 0019](0019-terminal-dashboard.md) made the dashboard the place to see what is going on and to
choose models, but a provider and its key still needed `mmate auth add NAME` and a hand edit of
`config.jsonc`. Someone setting mmate up had to leave the dashboard for the two things every setup
starts with, and a key typed into a shell lands in its history unless it is piped in.

## Decision

- **A tab, with popups for what changes it.** Providers is the fourth tab, between Models and Log. A
  provider has the same shape as a model or a session (a table, a detail panel, a cursor), so it is a
  tab like them. What changes it is a popup that takes every key while it is open, so `q`, `j` and
  the digits are typed, not obeyed: a preset list, a form (add, edit, store a key) and a question
  (remove, forget). The tab bar drops the space around each title when the window is narrower than the
  titles and that space need (75 columns), so seven tabs still fit the 64 columns the dashboard needs.
- **The rows.** Each provider with its API, base URL, the state of its key (`stored`, `env`, `login`,
  `none`, `missing`) and how many models it lists, why its last model list failed when it did, and
  then the stored keys no provider names, so none is out of reach. What opencode or the Codex login
  bring is listed and read-only: it is not in `config.jsonc`, and the next read of those programs
  would undo an edit.
- **Where a key goes.** From the field to `credentials.json`, in this process, through the
  `auth::save_at` that `mmate auth add` uses. Not through a child `mmate auth add --key` (a command
  line is readable by every program of the user, and by every user on Linux through `/proc`), not
  through the environment, and never into the config. `config.jsonc` gets only the credential's name
  (`auth.credential`). A key is stored only after the config change was tried and accepted, and the
  config goes into place last, so a change the config refuses stores no key and a key that cannot be
  stored changes nothing.
- **How input is masked.** A field is an `Input`: the text, a cursor, and a flag. A secret one is
  drawn from `Input::parts`, which gives a bullet for each character and has no other way out, so
  what reaches the terminal is how many characters were typed. Its `Debug` prints that count, and
  `Credential`'s `Debug` prints `<hidden>` for the key. The dashboard shows not even the last four
  characters that `mmate auth list` shows.
- **Paste.** Where the terminal can mark a paste, `Event::Paste` goes only to the field that has the
  cursor (outside a field it is ignored). On Windows crossterm has no paste event, so a paste arrives
  as typed keys. In a field they are taken the same way, and the line break at the end saves the form,
  as Enter does. Outside a form they would open forms and answer their questions (`s`, `x`, `y`), so
  the event loop gathers the keys that arrive within 15 ms of each other, and a batch of 12 or more
  characters with no form open (`PASTE_RUN`) is dropped with a message. No one types 12 characters in
  15 ms, and no key or URL is shorter.
- **What is refused.** The whole config is tried with `Config::load` on a copy beside the file before
  anything is written (`stage_config`), as `set_config` already did: a provider a model still names,
  a duplicate name, a base URL that is not `http(s)://` with a host, a key with a space, a key without a
  credential name, a key under the name of a login of another program (`claude-code`, `codex`,
  `opencode:*`, which `key_of` reads from their own files and would never use), a key typed over the
  name of a credential that already holds one (`s` replaces a key; a form must not do it by chance).
  The form stays open with the reason. Errors never quote the key, and neither do the errors of
  reading `credentials.json` (serde's wording quotes a value of the wrong type, which in that file is
  a key).
- **What cannot be undone is asked in words.** Removing a provider and forgetting a key are questions
  answered only by `y` (`k` also forgets the key when it is offered), never by Enter, so a stray Enter
  does nothing. A removal lists the models of yours that name the provider, and one that fails halfway
  (the provider is gone, its key could not be forgotten) says which half happened.
- **Storing a key changes only the credential.** `s` on a provider writes `auth.credential` and
  nothing else of its entry (`config::set_credential`), so a base URL with a trailing slash or the
  order of its keys does not change because a key was stored.
- **After a write.** The dashboard reads the config and the key names again at once and drops a snapshot
  the loader began before the write, then asks for the models of the provider as `mmate refresh --json`
  does, so a new provider fills in without a second step. A reload asked for while one runs goes
  again when it ends. The loader's staleness stamp covers the config and the cache of model lists, so
  the table follows either one changing.

## Evidence

- ratatui's own page on text input says to consider `ratatui-textarea` or `tui-input` for more than
  a basic field ([user input example](https://ratatui.rs/examples/apps/user_input/)). `ratatui-textarea`
  can mask with `set_mask_char`, but it also keeps undo history and a yank buffer of what was typed
  and has multi-line, search and selection a key field does not need
  ([README](https://github.com/ratatui/ratatui-textarea)); each is a copy of the key that a
  `Debug` or a stray `Ctrl-Y` can reach. `tui-prompts` has a password style but lists bracketed paste as
  not done ([README](https://github.com/ratatui/tui-widgets/blob/main/tui-prompts/README.md)). The
  field here is `src/tui/input.rs`, about 130 lines before its tests, with the one way to draw a secret.
- crossterm 0.29 documents that bracketed paste is "not supported in older Windows terminals", its
  Windows implementation of the command returns `Unsupported`, and its Windows console reader has no
  paste event, so the dashboard asks for bracketed paste only elsewhere.
- The tests read the screen, not the code: a key typed, pasted, or typed then pasted never appears on
  a screen of 64x16 to 200x60; two keys of the same length draw the same buffer cell for cell, and send
  the same bytes to a crossterm backend, so nothing about a key but its length reaches the terminal;
  with the masking switched off in `Input::parts` all three tests fail. After a full add, only
  `credentials.json` of the whole config and state folder holds the key.
- The real program, in a Windows console (ConPTY), with a temporary `MMATE_CONFIG`, `MMATE_STATE`
  and home folder: opening Providers, adding a provider with a key sent as one burst, replacing the key,
  forgetting it and removing the provider. The terminal's screen after every step and every byte sent to
  it held no part of either key, and after the key was forgotten no file of the folder held it. The run
  also found a race: a snapshot the loader began before a write could land after it and show the old
  providers beside the new files for a second. Hence the dropped snapshots. It found a second one: the
  loop drained only the events already waiting, and a console hands a paste over in pieces, so the first
  characters of a key sent to the list were read as keys (`s` opened the form, the rest filled it, the
  line break saved it). The loop now waits 15 ms for more before it reads a batch as finished; with that,
  the same burst is ignored and says so.

## Alternatives

- A popup from the Models tab only: it would hide the providers whose models are not in use, and a key
  that no provider names.
- Running `mmate auth add NAME --key KEY` as a child: no new code, but the key goes through a command
  line.
- Storing keys in the operating system's keychain: a different place for the key than the router, the
  shims and `mmate auth` read, and a dependency per platform for a file the user can already read.
- `ratatui-textarea` or `tui-prompts` for the fields: see the evidence.
- Zeroing the key in memory when the form closes: the key sits in a plain file the same user reads, so
  a memory scrape gains nothing, and the `String` of a form is the same kind of value as the one
  `auth::load` returns. Not defended.

## Consequences

- The tabs after Models move by one: Log is 5, Setup 6, Health 7, and the screenshots are numbered
  to match.
- The unit tests of the dashboard now run in a folder of their own and point `MMATE_STATE` at the
  test run's folder: a key pressed in a fuzz test used to write the route files of whoever ran it.
- The reason a provider's model list failed is shown in its panel. It is the HTTP status, "not JSON", or
  a transport error with the URL taken out (`discover::fetch` and `upstream::why`); the response body
  is never part of it, so it cannot carry a key.
- The event loop now waits up to 15 ms after an event for the next one. A held key repeats at most
  about 30 times a second, so the screen still draws between repeats; a batch is cut at 512 keys.
- A paste of 12 or more characters into the list on Windows is lost, with a message. The way to paste
  there is into a form. Windows Terminal, and bracketed paste on a Unix terminal, were not run here.
