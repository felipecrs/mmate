import * as vscode from "vscode"
import { homedir } from "node:os"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import type { Plan, PlannedSetting, Router } from "./mmate.ts"
import { choosable, effective, isSet, mergeSetting, rows, toWrite, valueFor, withProposedApi } from "./settings.ts"

const proposedEnabled = () => "LanguageModelThinkingPart" in vscode
const PROPOSED =
  "Restart VS Code once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off; chat and inline completions work."

const esc = (s: unknown) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!)

/** Where VS Code reads `enable-proposed-api` from: the data folder of this build (`~/.vscode`, `~/.vscode-insiders`). */
const argvFile = () => join(homedir(), vscode.env.appName.includes("Insiders") ? ".vscode-insiders" : ".vscode", "argv.json")

const config = (key: string) => {
  const dot = key.lastIndexOf(".")
  return vscode.workspace.getConfiguration(key.slice(0, dot)).inspect(key.slice(dot + 1))
}

/** Writes the settings the router recommends (it computes them, see `mmate vscode settings`, so they are the same here
 *  and in a dotfiles repository). A setting VS Code does not know (Copilot Chat is not installed or is older) is
 *  skipped, not an error; the keys that were skipped come back. */
export async function apply(roles: Plan["roles"], changes: PlannedSetting[]): Promise<string[]> {
  const skipped: string[] = []
  for (const c of changes) {
    const dot = c.key.lastIndexOf(".")
    try {
      const wanted = toWrite(roles, c)
      const value = wanted === undefined ? undefined : mergeSetting(config(c.key)?.globalValue, wanted)
      await vscode.workspace.getConfiguration(c.key.slice(0, dot)).update(c.key.slice(dot + 1), value, vscode.ConfigurationTarget.Global)
    } catch {
      skipped.push(c.key)
    }
  }
  return skipped
}

/** Points one setting at another model, and gives that model its family as the router does for the ones it recommends. */
export async function choose(p: Plan, key: string, handle: string): Promise<string[]> {
  const setting = rows(p).find((c) => c.key === key)
  const model = p.models.find((m) => m.handle === handle)
  const value = setting && valueFor(setting, p.models, handle)
  if (!setting || !model || value === undefined) return [key]
  const families = p.settings.find((c) => c.key === "github.copilot.chat.modelCapabilityOverrides")
  return apply(p.roles, [{ ...setting, value }, ...(families ? [{ ...families, value: { [handle]: { family: model.family } } }] : [])])
}

export async function enableProposedApi(on: boolean): Promise<void> {
  const file = argvFile()
  const text = await readFile(file, "utf8").catch(() => "")
  const next = withProposedApi(text, on)
  if (next === text) return
  await writeFile(file, next)
  const reload = on ? PROPOSED : "Restart VS Code to finish."
  void vscode.window.showInformationMessage(`mmate: ${reload}`)
}

/** The settings page: the model of each job, a choice per row, one button for the recommended models, and the proposed-API switch. */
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
    this.#panel.webview.onDidReceiveMessage(async (m: { type: string; key?: string; handle?: string }) => {
      const p = await this.router.plan().catch(() => undefined)
      const changes = p ? rows(p) : []
      const roles = p?.roles ?? {}
      if (m.type === "apply-all") await apply(roles, changes)
      else if (m.type === "apply") await apply(roles, changes.filter((c) => c.key === m.key))
      else if (m.type === "choose" && p && m.key && m.handle) await choose(p, m.key, m.handle)
      else if (m.type === "proposed") await enableProposedApi(true)
      this.onApplied()
      await this.render()
    })
    void this.render()
  }

  async render() {
    let table = ""
    let problem = ""
    try {
      const p = await this.router.plan()
      for (const c of rows(p)) {
        const now = effective(p.roles, c.key, config(c.key)?.globalValue)
        const mark = isSet(now, c.value) ? "✓ recommended" : `<button data-key="${esc(c.key)}">Use recommended</button>`
        let model = `<span class="m">${esc(c.detail)}</span>`
        if (choosable(c, p.models)) {
          const current = p.models.find((m) => valueFor(c, p.models, m.handle) === now)
          const options = p.models.map((m) => `<option value="${esc(m.handle)}"${m === current ? " selected" : ""}>${esc(m.label)}</option>`)
          if (!current) options.unshift(`<option selected disabled>${now === undefined ? "Not set" : esc(now)}</option>`)
          model = `<select data-key="${esc(c.key)}" aria-label="${esc(c.label)}">${options.join("")}</select>`
        }
        table += `<tr><td>${esc(c.label)}</td><td>${model}</td><td>${mark}</td></tr>`
      }
    } catch (e) {
      problem = `<p class="bad">${esc((e as Error).message)}</p>`
    }
    const nonce = Math.random().toString(36).slice(2)
    this.#panel.webview.html = `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}'">
<style>body{font-family:var(--vscode-font-family);padding:1.5em;max-width:52em}table{border-collapse:collapse;width:100%}td{padding:.4em .6em;border-bottom:1px solid var(--vscode-widget-border)}
.m{opacity:.7}select{background:var(--vscode-dropdown-background);color:var(--vscode-dropdown-foreground);border:1px solid var(--vscode-dropdown-border);padding:.2em}
button{background:var(--vscode-button-background);color:var(--vscode-button-foreground);border:0;padding:.3em .9em;cursor:pointer}.bad{color:var(--vscode-errorForeground)}.row{margin:1em 0}</style></head><body>
<h2>Models for VS Code</h2>${problem}
<p>Choose the model for each job: VS Code's chat and its helpers, inline completions and next edit suggestions. mmate recommends a small, fast model for quick jobs and a large one for the rest.</p>
<table>${table}</table>
<div class="row"><button data-all>Use recommended models for everything</button></div>
<h3>Next edit suggestions, completion model menu and thinking</h3>
<p>${proposedEnabled() ? "✓ On: next edit suggestions run, VS Code's completion model menu lists your models, and chat shows their thinking." : `Off: they need mmate in VS Code's argv.json. Turn it on below. ${PROPOSED}`}</p>
${proposedEnabled() ? "" : '<div class="row"><button data-proposed>Turn on (adds mmate to argv.json)</button></div>'}
<script nonce="${nonce}">const v=acquireVsCodeApi();document.addEventListener('click',e=>{const b=e.target.closest('button');if(!b)return;
v.postMessage(b.hasAttribute('data-all')?{type:'apply-all'}:b.hasAttribute('data-proposed')?{type:'proposed'}:{type:'apply',key:b.dataset.key})})
document.addEventListener('change',e=>{const s=e.target.closest('select');if(s)v.postMessage({type:'choose',key:s.dataset.key,handle:s.value})})</script>
</body></html>`
  }
}
