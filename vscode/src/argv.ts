import * as vscode from "vscode"
import { homedir } from "node:os"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { withProposedApi } from "./settings.ts"

const PROPOSED =
  "Restart VS Code once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off; chat and inline completions work."

/** Where VS Code reads `enable-proposed-api` from: the data folder of this build (`~/.vscode`, `~/.vscode-insiders`). */
const argvFile = () => join(homedir(), vscode.env.appName.includes("Insiders") ? ".vscode-insiders" : ".vscode", "argv.json")

export async function enableProposedApi(on: boolean): Promise<void> {
  const file = argvFile()
  const text = await readFile(file, "utf8").catch(() => "")
  const next = withProposedApi(text, on)
  if (next === text) return
  await writeFile(file, next)
  const reload = on ? PROPOSED : "Restart VS Code to finish."
  void vscode.window.showInformationMessage(`mmate: ${reload}`)
}
