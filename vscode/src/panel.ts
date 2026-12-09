import * as vscode from "vscode"
import { homedir } from "node:os"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import type { PlannedSetting, Router } from "./mmate.ts"
import { mergeSetting, withProposedApi } from "./settings.ts"

const proposedEnabled = () => "LanguageModelThinkingPart" in vscode

const esc = (s: unknown) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!)

/** Where VS Code reads `enable-proposed-api` from: the data folder of this build (`~/.vscode`, `~/.vscode-insiders`). */
const argvFile = () => join(homedir(), vscode.env.appName.includes("Insiders") ? ".vscode-insiders" : ".vscode", "argv.json")

const config = (key: string) => {
  const dot = key.lastIndexOf(".")
  return vscode.workspace.getConfiguration(key.slice(0, dot)).inspect(key.slice(dot + 1))
}

/** The settings the router recommends. It computes them (see `mmate vscode settings`), so they are the same here and in a dotfiles repository. */
async function plan(router: Router): Promise<PlannedSetting[]> {
  return (await router.plan()).settings
}

/** Writes the settings. A setting VS Code does not know (Copilot Chat is not installed or is older) is skipped, not an error;
 *  the keys that were skipped come back. */
export async function apply(changes: PlannedSetting[]): Promise<string[]> {
  const skipped: string[] = []
  for (const c of changes) {
    const dot = c.key.lastIndexOf(".")
    try {
      const value = mergeSetting(config(c.key)?.globalValue, c.value)
      await vscode.workspace.getConfiguration(c.key.slice(0, dot)).update(c.key.slice(dot + 1), value, vscode.ConfigurationTarget.Global)
    } catch {
      skipped.push(c.key)
    }
  }
  return skipped
}

export async function enableProposedApi(on: boolean): Promise<void> {
  const file = argvFile()
  const text = await readFile(file, "utf8").catch(() => "")
  const next = withProposedApi(text, on)
  if (next === text) return
  await writeFile(file, next)
  const reload = on ? "Restart VS Code to use mmate's inline completion model picker and thinking." : "Restart VS Code to finish."
  void vscode.window.showInformationMessage(`mmate: ${reload}`)
}

/** The settings page: what mmate recommends for each job, one button for all of it, and the proposed-API switch. */
export class SettingsPanel {
  static #current?: SettingsPanel
  readonly #panel: vscode.WebviewPanel

  static async show(router: Router, onApplied: () => void) {
    if (SettingsPanel.#current) return SettingsPanel.#current.#panel.reveal()
    SettingsPanel.#current = new SettingsPanel(router, onApplied)
  }

  private constructor(readonly router: Router, readonly onApplied: () => void) {
    this.#panel = vscode.window.createWebviewPanel("mmate.settings", "mmate", vscode.ViewColumn.Active, { enableScripts: true })
    this.#panel.onDidDispose(() => (SettingsPanel.#current = undefined))
    this.#panel.webview.onDidReceiveMessage(async (m: { type: string; key?: string }) => {
      const changes = await plan(this.router).catch(() => [] as PlannedSetting[])
      if (m.type === "apply-all") await apply(changes)
      else if (m.type === "apply") await apply(changes.filter((c) => c.key === m.key))
      else if (m.type === "proposed") await enableProposedApi(true)
      this.onApplied()
      await this.render()
    })
    void this.render()
  }

  async render() {
    let rows = ""
    let problem = ""
    try {
      const changes = await plan(this.router)
      for (const c of changes) {
        const now = config(c.key)?.globalValue
        const same = JSON.stringify(now) === JSON.stringify(c.value)
        rows += `<tr><td>${esc(c.label)}</td><td class="m">${esc(c.detail)}</td><td>${same ? "✓ set" : `<button data-key="${esc(c.key)}">Use</button>`}</td></tr>`
      }
    } catch (e) {
      problem = `<p class="bad">${esc((e as Error).message)}</p>`
    }
    const nonce = Math.random().toString(36).slice(2)
    this.#panel.webview.html = `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}'">
<style>body{font-family:var(--vscode-font-family);padding:1.5em;max-width:46em}table{border-collapse:collapse;width:100%}td{padding:.4em .6em;border-bottom:1px solid var(--vscode-widget-border)}
.m{opacity:.7}button{background:var(--vscode-button-background);color:var(--vscode-button-foreground);border:0;padding:.3em .9em;cursor:pointer}.bad{color:var(--vscode-errorForeground)}.row{margin:1em 0}</style></head><body>
<h2>mmate</h2>${problem}
<p>Point VS Code's Copilot Chat at your mmate models. Each row sets one of the settings that choose a model.</p>
<table>${rows}</table>
<div class="row"><button data-all>Use mmate's recommendation for everything</button></div>
<h3>Proposed APIs</h3>
<p>${proposedEnabled() ? "✓ Enabled: the completion model picker and thinking are available." : "Not enabled: the completion model picker and thinking are not available yet."}</p>
${proposedEnabled() ? "" : '<div class="row"><button data-proposed>Enable (adds mmate to argv.json, then restart VS Code)</button></div>'}
<script nonce="${nonce}">const v=acquireVsCodeApi();document.addEventListener('click',e=>{const b=e.target.closest('button');if(!b)return;
v.postMessage(b.hasAttribute('data-all')?{type:'apply-all'}:b.hasAttribute('data-proposed')?{type:'proposed'}:{type:'apply',key:b.dataset.key})})</script>
</body></html>`
  }
}

export { plan }
