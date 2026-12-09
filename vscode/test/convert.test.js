const test = require('node:test');
const assert = require('node:assert');
const { request, stream, information } = require('../convert');

test('a chat becomes an Anthropic request, tool results and images included', () => {
  const body = request('m', [
    { role: 1, content: [{ value: 'hi' }, { mimeType: 'image/png', data: new Uint8Array([1, 2]) }] },
    { role: 2, content: [{ value: 'looking' }, { callId: 'c1', name: 'ls', input: { p: '.' } }] },
    { role: 1, content: [{ callId: 'c1', content: [{ value: 'a.txt' }] }] },
  ], { tools: [{ name: 'ls', description: 'd', inputSchema: { type: 'object' } }], toolMode: 2 });
  assert.deepStrictEqual(body.messages.map((m) => m.role), ['user', 'assistant', 'user']);
  assert.strictEqual(body.messages[0].content[1].source.data, 'AQI=');
  assert.strictEqual(body.messages[1].content[1].input.p, '.');
  assert.strictEqual(body.messages[2].content[0].tool_use_id, 'c1');
  assert.strictEqual(body.tools[0].input_schema.type, 'object');
  assert.strictEqual(body.tool_choice.type, 'any');
});

test('an SSE stream becomes text and whole tool calls, even in odd chunks', () => {
  const got = [];
  const feed = stream((e) => got.push(e));
  const sse = [
    { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'ok' } },
    { type: 'content_block_start', index: 1, content_block: { type: 'tool_use', id: 't', name: 'ls' } },
    { type: 'content_block_delta', index: 1, delta: { type: 'input_json_delta', partial_json: '{"a"' } },
    { type: 'content_block_delta', index: 1, delta: { type: 'input_json_delta', partial_json: ':1}' } },
    { type: 'content_block_stop', index: 1 },
  ].map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');
  for (let i = 0; i < sse.length; i += 7) feed(sse.slice(i, i + 7));
  assert.deepStrictEqual(got, [{ text: 'ok' }, { call: { id: 't', name: 'ls', input: { a: 1 } } }]);
  assert.throws(() => stream(() => {})('data: {"type":"error","error":{"message":"boom"}}\n'), /boom/);
});

test('a router model is listed with room for its answer', () => {
  const i = information({ handle: 'h', id: 'x', name: 'N', provider: 'p', context: 100000, maxOutput: 8000, vision: false });
  assert.strictEqual(i.maxInputTokens + i.maxOutputTokens, 100000);
  assert.strictEqual(i.capabilities.imageInput, false);
});
