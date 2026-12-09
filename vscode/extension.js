// mmate in VS Code: the models of the router appear in the chat model picker, and answer through it.
import { spawn } from 'node:child_process';
import * as vscode from 'vscode';
import { information, request, stream } from './convert.js';

const settings = () => vscode.workspace.getConfiguration('mmate');
const base = () => (settings().get('url') || process.env.MMATE_URL || 'http://127.0.0.1:8789').replace(/\/$/, '');
const get = async (path) => {
  const res = await fetch(base() + path);
  if (!res.ok) throw new Error(`${path}: ${res.status}`);
  return res;
};

// An on-demand router stays while a registration is open, and goes when the last one closes.
const registration = new AbortController();

async function ensureRouter() {
  try {
    await get('/__healthz');
  } catch {
    spawn(settings().get('binary') || 'mmate', ['serve', '--on-demand'], { detached: true, stdio: 'ignore', windowsHide: true }).unref();
    for (let i = 0; i < 20; i++) {
      await new Promise((r) => setTimeout(r, 250));
      if (await get('/__healthz').then(() => true, () => false)) break;
    }
  }
  fetch(base() + '/__register', { signal: registration.signal }).catch(() => {});
}

/** @implements {vscode.LanguageModelChatProvider} */
class Provider {
  #changed = new vscode.EventEmitter();
  onDidChangeLanguageModelChatInformation = this.#changed.event;
  refresh = () => this.#changed.fire();

  async provideLanguageModelChatInformation({ silent }) {
    try {
      await ensureRouter();
      return (await (await get('/__models')).json()).map(information);
    } catch (e) {
      if (!silent) vscode.window.showErrorMessage(`mmate: ${e.message}. Is mmate installed (mmate.binary)?`);
      return [];
    }
  }

  async provideLanguageModelChatResponse(model, messages, options, progress, token) {
    await ensureRouter();
    const abort = new AbortController();
    token.onCancellationRequested(() => abort.abort());
    const res = await fetch(base() + '/v1/messages', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'anthropic-version': '2023-06-01' },
      body: JSON.stringify(request(model.id, messages, options)),
      signal: abort.signal,
    });
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`);
    const feed = stream((e) => {
      if (e.text) progress.report(new vscode.LanguageModelTextPart(e.text));
      else progress.report(new vscode.LanguageModelToolCallPart(e.call.id, e.call.name, e.call.input));
    });
    for await (const chunk of res.body.pipeThrough(new TextDecoderStream())) feed(chunk);
  }

  provideTokenCount(_model, text) {
    return Math.ceil((typeof text === 'string' ? text : JSON.stringify(text.content)).length / 4);
  }
}

export function activate(context) {
  const provider = new Provider();
  context.subscriptions.push(
    vscode.lm.registerLanguageModelChatProvider('mmate', provider),
    vscode.workspace.onDidChangeConfiguration((e) => e.affectsConfiguration('mmate') && provider.refresh()),
  );
}

export function deactivate() {
  registration.abort();
}
