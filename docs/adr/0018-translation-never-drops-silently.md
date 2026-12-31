# ADR 0018: Translation carries a feature, emulates it, or says what it left out

Status: accepted (2026-12-10).

## Context

Claude Code speaks the Anthropic Messages API, and most providers speak chat completions or
Responses. The translators carried images, tool calls and thinking, and dropped the rest without a
word: `cache_control` markers, server tools, `top_k`, documents and search results, and the
images inside tool results (a `tool` message takes text only). A conversation could lose a PDF the
user attached and the model answered as if it had never been there.

## Decision

Every feature of a request has one of four fates on a translated API, and `mmate check` prints them
for the APIs of the models it checks (`translate::features`):

- **native**: text, images, tool calls and results; Responses also carries thinking in the thinking
  block's signature (`rs:...`), with no router-side memory.
- **emulated**: an image inside a tool result follows it as a user message; thinking history on chat
  is sent as reasoning text; `cache_control` goes through as content parts on a provider with
  `cacheControl: true` (OpenRouter's chat API takes them for Anthropic and Gemini models).
- **left out, and logged**: what only changes speed or cost: `cache_control` without that option,
  server tools, `top_k`, and on Responses `temperature`, `top_p` and `stop_sequences`. The
  audit line lists them in `dropped`. The records of Anthropic's own server-side work
  (`redacted_thinking`, `server_tool_use`, `web_search_tool_result`, ...) are skipped without a log
  line, since the model never needs them.
- **refused**: any other block type (`document`, `search_result`, ...) is a 400 that names it, and
  nothing reaches the provider.

Emulations are stateless: the state they need travels in a block the client sends back, never in a
session store of the router. A feature that needs memory gets an ADR first.

## Consequences

- A conversation holding a PDF stops on a chat provider instead of losing the PDF. Documents and
  web search are the next emulations (extract the text in the router, run the search through a
  configured endpoint); they are open issues, not decisions.
- `metadata` and `safeguards` are not in the list: a provider's `drop` removes them on purpose, since
  they carry the working directory and account ids.

## Addendum, 2026-12-10

- Mid-conversation tool changes (`tool_reference` in a tool result, `tool_addition`, `tool_removal`) are dropped
  or emulated, not refused: `tools` is rebuilt on every request, so the markers tell the target nothing, and a
  `tool_removal` takes its tool out of the translated list.
- A response is also something we carry. A chat model that writes its tool call into its text (a `<tool_call>` tag
  and no `tool_calls`) used to end the harness's turn with a normal stop and no error. It now ends in an
  `overloaded_error`, which harnesses retry (a `529` when not streamed, an `error` event when streamed). The router
  does not retry by itself: the text has already reached the harness by then, and buffering every stream to be
  able to would delay all of them.
- 2026-12-17 ([#22](https://github.com/felipecrs/mmate/issues/22)): a GLM call whose head the provider ate leaves no
  `<tool_call` in the text, only the arguments (`<arg_key>`, `<arg_value>`, their closers) or the closing tag, and slipped
  past the check above. Those markers with no opening tag before them are a leak too. The call itself cannot be rebuilt:
  the tool's name went with the head, so an error to retry is all there is. A model writing about the format has
  written the opening tag first, and is not flagged.
- 2026-12-26: a JSON schema (`output_config.format`) and `disable_parallel_tool_use` had no fate at all: the chat
  translator never read them. They go as `response_format` and `parallel_tool_calls`. Some providers cannot take them
  ([DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion) has no `json_schema`, nor do some Groq or
  [NanoGPT](https://docs.nano-gpt.com/migrate-from-openrouter) models) and answer 400, which would fail requests that
  worked while the fields were lost. So on a 400 or 422 the router leaves one of them out, sends the request again, and
  logs it once that works. It does not read the refusal for the field's name:
  [Gemini's](https://discuss.ai.google.dev/t/function-calling-with-a-response-mime-type-application-json-is-unsupported/105093)
  ("Function calling with a response mime type: 'application/json' is unsupported") names none, and any list of
  wordings, providers or settings would be out of date. A 400 about something else costs a second try and is still the
  answer. The schema goes with `strict: false`, since OpenAI's strict mode refuses schemas with optional properties; a
  client that asked for `strict` has it in `dropped`.

## Addendum, 2026-12-26

- A call written as `<invoke name="…">` is made, not retried. It is DeepSeek's own format
  ([`<｜DSML｜invoke>`](https://huggingface.co/deepseek-ai/DeepSeek-V4-Flash/blob/main/encoding/README.md)) without its
  `｜DSML｜` marker, so the server's parser passes it on as text. In one Claude Code session on DeepSeek V4.1 Flash,
  5 replies out of about 600 did this, each ending the turn. Unlike GLM's eaten head, the name and the arguments are
  all there.
- Text that becomes a call runs a command, so it has to be a call and nothing else: at the start of a line, outside a
  code block, the last thing in a reply the model finished, naming an offered tool, giving each argument it requires
  and none it does not declare. A reply that stopped for any reason but `stop`, a call or an end-of-sequence token
  ([DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion) also has `aborted` and
  `insufficient_system_resource`) runs nothing. Several calls need their wrapper. In a request with tools, anything
  else that holds an `<invoke>` and ends in a closing tag is still the error to retry, as is a reply that ends in a
  GLM call, wrapped or not. The format has no escaping, so an argument written to look like the end of one call and the start of another reads as two. The
  harness's permissions and Auto mode apply to a rebuilt call as to any other. A reply that quotes such a block,
  outside a code block, as its very last words would run it.
- 2026-12-30 ([#91](https://github.com/felipecrs/mmate/issues/91)): a whole GLM call,
  `<tool_call>name<arg_key>k</arg_key><arg_value>v</arg_value></tool_call>`, is made under the same rules, where it
  was only retried. [GLM's template](https://huggingface.co/zai-org/GLM-4.5/blob/main/chat_template.jinja) writes a
  string as it is and anything else as JSON, without saying which. Where the tool's schema takes a string, alone or
  among other types, the text is the value (`null` for `["string","null"]` stays `"null"`); elsewhere it is read as
  JSON when it parses (`1` in an `enum` with no `type` becomes a number). GLM-4.5 breaks lines between the tags and
  [GLM-4.7](https://huggingface.co/zai-org/GLM-4.7/blob/main/chat_template.jinja) does not; both are read. GLM has no
  wrapper of its own, so two calls are retried unless one surrounds them. Its later templates also write a call right
  after the prose, with no line break: that one does not start a line, and is still retried. So is a call whose head
  the server ate (#22).
- 2026-12-30: a block with a call's tags anywhere before it is not run, in either format. A call that did not close
  may be quoting that block in its argument, and running it would run what was only written. An `<invoke>` block after
  an unclosed one ran until now. For the same reason an argument that holds GLM's tags (in a `<tool_call>`) or an
  `<invoke` opening (in an `<invoke>`) is not whole: the next call may have been taken for part of it. The cost is a
  retry: a model that names a tag in its prose and then writes a call is sampled again, and so is a leaked call that
  writes a file about these formats. Asking `leaked_call` about the text before the block was not enough: a fenced
  example inside the open argument hid the open call from it, and it does not see an open `<invoke>`.
- A stream is held back only from where such a block may start, with `ping` events meanwhile. Everything else streams
  as before.
- This is the router's. The VS Code extension, which translates in its own process, shows such a call as text, as
  before.
- A tool a message defines (`tool_definition`, which Claude Code sends for tools it learns of mid-conversation) is
  added to the translated `tools`. It had been dropped with the `tool_addition` block, so the model never got its
  schema.
- A server tool is not only a matter of speed or cost when it is all a request has: such a request is refused.
  Claude Code's `WebSearch` sends one of its own, with `web_search_20250305` as the only tool. With the tool left out,
  the model got "Perform a web search for the query: …" and nothing else, answered from memory, and Claude Code took
  that for search results (DeepSeek V4.1 Flash named Rust 1.88, of June 2025, as the newest release). Refused, the
  tool call fails and says why. Beside other tools a server tool is left out and logged as before. So is
  `web_search` in Codex's requests (Codex 0.180.0 sends it beside its function tools), which had not been logged at
  all. Only `function` tools count there, since no other is translated. A chat client's `web_search_options`
  follows the same rule. The advisor alone is not refused: the router leaves it out for every provider of the
  user's anyway, and a reply without it makes nothing up.

## Addendum, 2026-12-27

- A `chat` provider with `cacheControl: true` got markers on text only. The one Claude Code puts on the last tool
  result was lost, with nothing logged, so of a tool loop only the system prompt was marked for the cache. Markers now go where
  OpenRouter takes them: a text part inside the `tool` message (cache reads reported for that place in
  [opencode#57199](https://github.com/anomalyco/opencode/issues/57199)), the
  [tool definition](https://cdn.jsdelivr.net/npm/@openrouter/sdk@1.5.290/esm/models/chatfunctiontool.d.ts), the image
  part (as OpenRouter's
  [AI SDK provider](https://github.com/OpenRouterTeam/ai-sdk-provider/blob/7c043a08/src/chat/convert-to-openrouter-chat-messages.ts)
  sends it, though its SDK types declare none) and the request's own field. A marker with no such place is logged.
  The same provider puts a tool result's marker on the `tool` message itself, and opencode#57199 is a gateway that
  reads only that. The text part is what the SDK types declare, so it is the one sent.
- A Responses client's `text.format` of type `json_object` was dropped. It is emulated with the instruction a chat
  client's `response_format` already gets. Codex 0.180.0 itself has only `json_schema`.
- Codex's `namespace` groups and `custom` tools are still not carried, but are logged. 0.180.0 sends its own tools
  in three groups and each MCP server's in one more. Carrying a group would mean mapping its calls back to the group
  Codex expects.
- For the GPT models its catalog marks `use_responses_lite`
  ([models.json](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/models-manager/models.json)), Codex sends
  no `tools`: they travel in an `input` item of type `additional_tools`. With `gpt-6.2-sol` every tool was there, the
  shell among them (`exec`, a `custom` tool). The item was skipped with nothing logged, and is now logged. Carrying it
  is a change of its own: without `custom` tools the model would still have no shell.
- The Codex translation still read only what it carried, so fields, past input items and content parts went with
  nothing logged. It now keeps a list of what it carries, as the chat completions translation does. What needs
  nothing done is carried: `include` of `reasoning.encrypted_content`, a `reasoning.context` of `all_turns`, a
  `reasoning.summary` of `auto` or `detailed` (the thinking a provider returns is the summary) and
  `prompt_cache_key`, which names the session. An image with a `file` source in an Anthropic request is logged too.
  Logging is all this does: an image a tool returns still goes as base64 text, the `custom_tool_call_output` of a
  logged call is still sent without it, which a provider may refuse, and Claude 4.7 and later on a `messages`
  provider [return no thinking text](https://platform.claude.com/docs/en/build-with-claude/thinking-troubleshooting)
  to summarize unless asked.

- Later that day, `namespace` groups, `custom` tools and `additional_tools` were carried. Codex 0.180.0 runs what
  comes back, seen with `gpt-6.2-sol` and `gpt-6-luna` (a shell command and an MCP call inside `exec`) and with a model name of the user's own (the MCP call by
  its group), against stand-in `chat` and `messages` providers, and once on NanoGPT.
  - A `namespace` member is offered as `group__tool`, the name Codex's own code mode gives it
    ([code_mode.rs](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/tools/src/code_mode.rs)); the
    `functions` group adds nothing. A name over 64 characters, what
    Chat Completions takes, is cut and ends in a hash. The router keeps the request's names to put `namespace` back on the call, so
    nothing is stored between requests.
  - A `custom` tool is a function with one string argument, `input`. The call goes back as a `custom_tool_call`,
    whole: its input is inside the arguments' JSON, so it is not streamed in pieces. The grammar is written into the
    description and logged as `tool grammar`, as `strict` is: the model is asked, not held to it.
  - A tool's output can be a list of text and images. It goes as those blocks, so an image is one, and no longer
    base64 text. Code mode's `notify` sends a second output for one call, which is added to the first: a call has one
    result.
  - `tool_search` is still not carried. Codex runs it itself to bring in deferred tools, under `gpt-5.5` the MCP ones,
    and carrying it means adding to the tools list from a past output, as `tool_addition` does. Since 2026-12-31
    `mmate codex` sets `supports_search_tool: false` in its catalog for a name another API answers, and Codex 0.180.0
    then [declares MCP tools directly](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/mcp_tool_exposure.rs),
    so nothing is deferred and nothing needs carrying. Seen with a stand-in `chat` provider: under `gpt-5.5` the MCP
    tool was missing before and called after (18 tools sent instead of 8). An entry with `tool_mode: code_mode_only`
    (every bundled one but `gpt-5.5`) is left alone: it reaches MCP tools through `exec` already, and turning search
    off only copied their declarations into `exec`'s description on every request (18.5 to 21.8 KB of tools under
    `gpt-5.6-sol`, with a one-tool server). Two names still go without under `gpt-5.5`: one of a session started in
    `native` mode, which gets no catalog, and one that is not in the catalog and that Codex reads with the `gpt-5.5`
    entry by its prefix or namespace.
  - A tool that cannot be carried, when it leaves the model no tool, now refuses the request, as server tools do.
    Logging it only let the model make the result up.
  - A `tool_result` is taken only right after its call, so any other output goes as user text inside
    `<tool_output>` tags, which end before whatever the user says next. Codex files context under a tool's name with no call
    ([additional_context.rs](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/context/world_state/additional_context.rs),
    which sends it as a user message elsewhere), `notify` can report after the model called another tool, and a
    `local_shell_call`, which is skipped, has a `function_call_output`.
  - A message between agents (`agent_message`) goes as user text: it is how a spawned agent gets its task. A
    `collaboration` call goes back with `encrypted_function_args: []`, or Codex takes its message for encrypted
    ([router.rs](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/tools/router.rs)).

## Addendum, 2026-12-29

- A `reasoning.summary` of `auto` or `detailed` from a Responses client
  ([#82](https://github.com/felipecrs/mmate/issues/82)) now asks Claude 4.6 and later on a `messages` provider for
  `thinking: {"type": "adaptive", "display": "summarized"}`. What
  [each model accepts](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration) decides:
  - From 4.7 on the default is `omitted`: the model thinks (5 and later, always) and nobody sees it.
  - 4.6, 4.7 and 4.8 think only when asked, so this turns thinking on. Codex 0.180.0 sends `summary: auto` with every
    request to a model it does not know, so that is each session on one of them. It is what Claude Code asks of the same
    models, and an effort of `none` still means no thinking there, unless the model pins another. It goes as `off`:
    Claude has no [effort](https://platform.claude.com/docs/en/build-with-claude/effort) by that name, and where the
    model has no `off` to send, the audit line says `reasoning_effort`.
  - 4.5 and earlier answer a 400 to `adaptive`. Extended thinking would need a token budget nobody chose, so the
    summary is left out and logged. So it is for a Claude whose id has no version (`claude-mythos-preview`), and for
    4.6 sent a `temperature` under 1, a `top_p` under 0.95 or a `top_k`, which it refuses while it thinks.
  - Only an id that reads as a Claude's gets the field, behind a gateway too: Claude Code's requests take the same
    `adaptive` there. Another model on a `messages` provider may refuse it, and is sent nothing.
  - It is decided on the body as it is sent, after the config's `body` and `drop`. A `thinking` of the config's, or of a
    reasoning setup, keeps its type and gets the `display` if it has none. `disabled` and `between_tools` refuse one, so
    the summary is logged instead, as it is with `"drop": ["thinking"]`.

## Addendum, 2026-12-31

- Refusing `document` and `search_result` blocks did not stop at the request that brought one: harnesses send the whole
  history with every turn, so after one PDF read on a translated model every later request was a 400. They are carried
  now. A text or content document and a search result are text between `<document>` or `<search_result>` tags, with
  title, source and context. A PDF is the file part each API has:
  [`input_file`](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_input_file_param.py)
  on Responses, [`file`](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_content_part_param.py)
  on Chat Completions (PDF only, and no URL), `inlineData` on Gemini.
- Not every provider takes a file: [Ollama](https://github.com/ollama/ollama/blob/main/openai/openai.go) answers
  `invalid message format`, a 400 that names nothing, and Ollama lists
  [text and image parts only](https://docs.ollama.com/api/openai-compatibility). A setting like `vision` would still end
  the session until someone found it, so there is none: a request with a PDF that is refused (400, 413, 415, 422) is
  sent again with a note in the PDF's place, `dropped` says `documents` and `refusal` keeps the status, type, code and
  parameter. Not the message: it may quote the request back, and the audit log never holds the conversation.
  Nothing is remembered, so such a conversation is sent twice each turn (up to six times with a JSON schema and the
  one-call limit, which are left out one by one before the PDF, put back with it gone and left out again); remember it
  per model if the audit log shows many. A provider that accepts the part and ignores it cannot be detected.
- A chat client's `input_audio` was refused for a model on another API, so its session ended as with a PDF. It is now a
  `document` of an `audio/` type in the pivot: [`inlineData`](https://ai.google.dev/gemini-api/docs/generate-content/audio)
  on Gemini, [`input_audio`](https://developers.openai.com/api/docs/guides/audio-understanding) on Responses, and a note
  on Messages, whose [reference](https://platform.claude.com/docs/en/api/messages/create) has no audio block. `dropped`
  says `audio`.
- Only some OpenAI models take audio, so a refusal is retried with a note, as for a PDF. That goes for a `chat`
  provider too, which gets a chat client's own request. The audio goes first, alone: a provider that reads PDFs and no
  audio would otherwise lose every PDF on every later turn. The PDFs go alone next, then both.
- OpenRouter refuses audio with a 404 ("No endpoints found that support input audio") and llama.cpp with a 500
  ([`audio input is not supported`](https://github.com/ggml-org/llama.cpp/blob/6ea86e84164929ef675bc0dbbfaef131f9117427/tools/server/server-common.cpp#L1486)),
  so those two statuses count too, only when the refusal says `audio`, and one about audio never costs a PDF. Any other
  500 goes on to the `fallback`.
- A chat client's `file` part on a `chat` provider was passed on and never retried, so a refused one ended the session.
  It is now noted like audio: `dropped` says `documents` for PDFs and `files` for any other. The audio goes first, then
  the files that are no PDF (Chat Completions takes PDFs only, so one other file would cost every PDF), then every file,
  then the last two without the audio too, so none costs another. A file by URL or `file_id` counts as a PDF, which it
  may be. Translated APIs note other files while translating, so they try the audio, the PDFs, then both. What refuses a
  file:
  [OpenAI](https://developers.openai.com/api/docs/guides/file-inputs) takes only PDFs on Chat Completions, with a 400;
  llama.cpp answers 400
  [`unsupported content[].type`](https://github.com/ggml-org/llama.cpp/blob/6ea86e84164929ef675bc0dbbfaef131f9117427/tools/server/server-common.cpp#L1516);
  OpenRouter [parses PDFs for any model](https://openrouter.ai/docs/guides/overview/multimodal/pdfs), but was
  [seen](https://theaijudge.com/en/blog/we-gave-nine-llms-the-same-pdf) (`engine: native`) answering 404
  `No endpoints found that support file input`. So a 404 or 500 that says `file input` counts too, on a translated API
  as well.
- A chat client's PDF reaches a `messages` provider as a `document` block, and one that takes none refused every later
  turn ([DeepSeek](https://api-docs.deepseek.com/guides/anthropic_api/): base64 sources "return a `400` error"). The
  chat front retries it with a note: that line has the `refusal`, and `documents` once the provider takes it. Claude
  Code's own requests are passed on as they were.
- A refusal that says the conversation is too long is not retried, or the harness would never compact it. Which words
  count is what Claude Code 2.1.358 did against a stand-in refusing every request that held the PDF. On those of OpenAI
  (both APIs), Gemini, llama.cpp, xAI, Moonshot, Alibaba, Groq and Bedrock it left the PDF out of the summary request
  once that was refused too, and went on. On Anthropic's `exceed context limit` it asked for less output. On
  Anthropic's `prompt is too long: N tokens > M` it kept the PDF in the summary request and every later turn failed, so
  that one is retried without the PDF. On `context window exceeded` and `invalid message format` it only showed the
  error.
- Measured the same way on 2.1.358 with every request refused: it also answers `Prompt is too long` to MiniMax's
  `context window exceeds limit`, z.ai's `Prompt exceeds max length`, Novita's `longer than the model's context length`
  and OpenAI's `context_length_exceeded`. It only shows GitHub Copilot's `prompt token count of N exceeds the limit of
  M`, z.ai's `Prompt too long` and `Prompt 超长`, LM Studio's `greater than the context length` and LiteLLM's `context
  window exceeded`.
- A chat program got the refusals of `chat` and `messages` providers as they came before these retries, so in doubt it
  still does. For the chat front, any refusal that speaks of the context, the input length or too many tokens goes through, those above and Anthropic's
  `prompt is too long` included. That covers the overflow wordings
  [opencode](https://github.com/anomalyco/opencode/blob/a42817e94946e4f0f249b9cc3ed44d96fb982ec5/packages/ai/src/provider-error.ts)
  compacts on, but for a bare `exceeds the limit of N`, which a file that is too big can be told too. A wording with
  none of those words still costs the request its files.
- Codex 0.180.0 sends no file:
  [`ContentItem`](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/models.rs) has no
  `input_file`. One from another Responses client is still left out and logged.
- A reply that only mentioned `<tool_call`, `<arg_key>` or `<arg_value>` was taken for a leaked call, so an answer
  about Qwen's or GLM's format was an error that the harness retried and paid for again. A call let through is lost
  and a false error is only retried, so such a reply is cleared only when every tag in it is a mention: quoted on its
  own, named as one (`<tool_call> tag,`), or in code (backticks or a closed fence) whose tags are all paired, or a
  fence that holds a bare `<tool_call>`. Nothing is flagged that was not before.
- Rejected: telling a mention from a call by what follows an unquoted tag, or taking all code for a mention; both let
  cut calls through. Rejected too: judging what is left after hiding mentions by the old rule. That rule looks at the
  last `<tool_call`, so in a call cut in a parser's source, hiding a later mention made an earlier, closed tag the
  last one.
- Gaps: a call that lost its opening and closing tags and holds only mentions passes. The old rule already passed a
  whole call inside a code fence, and a call cut after an argument that holds `</tool_call>`.
