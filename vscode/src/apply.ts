import * as vscode from "vscode"
import { homedir } from "node:os"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import type { Plan, PlannedSetting } from "./mmate.ts"
import { mergeSetting, toWrite, withProposedApi } from "./settings.ts"

const PROPOSED =
  "Restart VS Code once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off; chat and inline completions work."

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

export async function enableProposedApi(on: boolean): Promise<void> {
  const file = argvFile()
  const text = await readFile(file, "utf8").catch(() => "")
  const next = withProposedApi(text, on)
  if (next === text) return
  await writeFile(file, next)
  const reload = on ? PROPOSED : "Restart VS Code to finish."
  void vscode.window.showInformationMessage(`mmate: ${reload}`)
}
