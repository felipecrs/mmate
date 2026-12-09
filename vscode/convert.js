// Pure conversions between VS Code's language model messages and the Anthropic Messages API the mmate router
// serves. No `vscode` import, so `node --test` runs them.

const USER = 1;

const isText = (p) => typeof p.value === 'string';
const isToolCall = (p) => typeof p.callId === 'string' && typeof p.name === 'string' && 'input' in p;
const isToolResult = (p) => typeof p.callId === 'string' && Array.isArray(p.content);
const isImage = (p) => typeof p.mimeType === 'string' && p.data instanceof Uint8Array && p.mimeType.startsWith('image/');

function blocksOf(content) {
  const blocks = [];
  for (const p of content) {
    if (isToolResult(p)) {
      const inner = p.content.filter(isText).map((c) => ({ type: 'text', text: c.value }));
      blocks.push({ type: 'tool_result', tool_use_id: p.callId, content: inner.length ? inner : [{ type: 'text', text: '' }] });
    } else if (isToolCall(p)) {
      blocks.push({ type: 'tool_use', id: p.callId, name: p.name, input: p.input ?? {} });
    } else if (isImage(p)) {
      blocks.push({ type: 'image', source: { type: 'base64', media_type: p.mimeType, data: Buffer.from(p.data).toString('base64') } });
    } else if (isText(p)) {
      if (p.value) blocks.push({ type: 'text', text: p.value });
    }
  }
  return blocks;
}

/** The request body for /v1/messages. System text comes in as a leading user message in VS Code, so none is sent. */
function request(model, messages, options) {
  const out = [];
  for (const m of messages) {
    const role = m.role === USER ? 'user' : 'assistant';
    const content = blocksOf(m.content);
    if (!content.length) continue;
    const last = out[out.length - 1];
    if (last && last.role === role) last.content.push(...content);
    else out.push({ role, content });
  }
  const body = { model, max_tokens: options?.modelOptions?.max_tokens ?? 8192, stream: true, messages: out };
  const tools = (options?.tools ?? []).map((t) => ({ name: t.name, description: t.description ?? '', input_schema: t.inputSchema ?? { type: 'object' } }));
  if (tools.length) body.tools = tools;
  if (tools.length && options?.toolMode === 2) body.tool_choice = { type: 'any' };
  return body;
}

/** Turns an SSE stream into calls of `emit({ text })` and `emit({ call: { id, name, input } })`. Returns a feed function. */
function stream(emit) {
  let buffer = '';
  const tools = new Map();
  return (chunk) => {
    buffer += chunk;
    let at;
    while ((at = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, at).trimEnd();
      buffer = buffer.slice(at + 1);
      if (!line.startsWith('data:')) continue;
      let e;
      try { e = JSON.parse(line.slice(5)); } catch { continue; }
      if (e.type === 'content_block_start' && e.content_block?.type === 'tool_use') {
        tools.set(e.index, { id: e.content_block.id, name: e.content_block.name, json: '' });
      } else if (e.type === 'content_block_delta') {
        if (e.delta?.type === 'text_delta') emit({ text: e.delta.text });
        else if (e.delta?.type === 'input_json_delta' && tools.has(e.index)) tools.get(e.index).json += e.delta.partial_json;
      } else if (e.type === 'content_block_stop' && tools.has(e.index)) {
        const t = tools.get(e.index);
        tools.delete(e.index);
        let input = {};
        try { input = t.json ? JSON.parse(t.json) : {}; } catch { /* a call the model cut short */ }
        emit({ call: { id: t.id, name: t.name, input } });
      } else if (e.type === 'error') {
        throw new Error(e.error?.message ?? 'the model failed');
      }
    }
  };
}

/** What VS Code lists for a router model. */
function information(m) {
  const context = m.context ?? 128000;
  const output = Math.min(m.maxOutput ?? 16000, Math.floor(context / 2));
  return {
    id: m.handle,
    name: m.name ?? m.handle,
    family: m.id,
    version: '1',
    detail: m.provider,
    tooltip: `${m.handle} on ${m.provider}`,
    maxInputTokens: context - output,
    maxOutputTokens: output,
    capabilities: { toolCalling: true, imageInput: m.vision !== false },
  };
}

module.exports = { request, stream, information };
