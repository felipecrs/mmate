// mmate in VS Code: the models of the router appear in the chat model picker, and answer through it.
const vscode = require('vscode');
const http = require('http');
const { spawn } = require('child_process');
const { request, stream, information } = require('./convert');

let held; // the registration that keeps an on-demand router alive while VS Code is open

function base() {
  const configured = vscode.workspace.getConfiguration('mmate').get('url');
  return (configured || process.env.MMATE_URL || 'http://127.0.0.1:8789').replace(/\/$/, '');
}

function get(path) {
  return new Promise((resolve, reject) => {
    http.get(base() + path, (res) => {
      let text = '';
      res.on('data', (d) => (text += d));
      res.on('end', () => (res.statusCode < 300 ? resolve(text) : reject(new Error(`${path}: ${res.statusCode}`))));
    }).on('error', reject);
  });
}

async function ensureRouter() {
  try { await get('/__healthz'); } catch {
    const binary = vscode.workspace.getConfiguration('mmate').get('binary') || 'mmate';
    spawn(binary, ['serve', '--on-demand'], { detached: true, stdio: 'ignore', windowsHide: true }).unref();
    for (let i = 0; i < 20; i++) {
      await new Promise((r) => setTimeout(r, 250));
      try { await get('/__healthz'); break; } catch { /* not up yet */ }
    }
  }
  if (!held) {
    held = http.get(base() + '/__register', () => {});
    held.on('error', () => { held = undefined; });
  }
}

class Provider {
  constructor() {
    this.changed = new vscode.EventEmitter();
    this.onDidChangeLanguageModelChatInformation = this.changed.event;
  }

  async provideLanguageModelChatInformation(options) {
    try {
      await ensureRouter();
      return JSON.parse(await get('/__models')).map(information);
    } catch (e) {
      if (!options.silent) vscode.window.showErrorMessage(`mmate: ${e.message}. Is mmate installed (mmate.binary)?`);
      return [];
    }
  }

  async provideLanguageModelChatResponse(model, messages, options, progress, token) {
    await ensureRouter();
    const body = request(model.id, messages, options);
    const abort = new AbortController();
    token.onCancellationRequested(() => abort.abort());
    const res = await fetch(base() + '/v1/messages', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'anthropic-version': '2023-06-01' },
      body: JSON.stringify(body),
      signal: abort.signal,
    });
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`);
    const feed = stream((e) => {
      if (e.text) progress.report(new vscode.LanguageModelTextPart(e.text));
      else if (e.call) progress.report(new vscode.LanguageModelToolCallPart(e.call.id, e.call.name, e.call.input));
    });
    const decoder = new TextDecoder();
    for await (const chunk of res.body) feed(decoder.decode(chunk, { stream: true }));
  }

  async provideTokenCount(model, text) {
    const s = typeof text === 'string' ? text : JSON.stringify(text.content ?? '');
    return Math.ceil(s.length / 4);
  }
}

function activate(context) {
  const provider = new Provider();
  context.subscriptions.push(vscode.lm.registerLanguageModelChatProvider('mmate', provider));
  context.subscriptions.push(vscode.workspace.onDidChangeConfiguration((e) => {
    if (e.affectsConfiguration('mmate')) provider.changed.fire();
  }));
}

function deactivate() { held?.destroy(); }

module.exports = { activate, deactivate };
