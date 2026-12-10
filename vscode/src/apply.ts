import * as vscode from "vscode"
import type { Plan, PlannedSetting } from "./mmate.ts"
import { mergeSetting, toWrite } from "./settings.ts"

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
