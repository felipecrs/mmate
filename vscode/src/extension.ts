import * as vscode from "vscode"
import { CompletionProvider, register as registerCompletions } from "./completions.ts"
import { NextEditProvider, register as registerNextEdits } from "./edits.ts"
import { Health } from "./health.ts"
import { Router } from "./mmate.ts"
import { SettingsPanel, apply } from "./panel.ts"
import { rows } from "./settings.ts"
import { resolveBinary } from "./state.ts"
import { ModelProvider } from "./provider.ts"

const config = () => vscode.workspace.getConfiguration("mmate")

/** What a test can reach: the pieces of the running extension. */
export interface Api {
  router: Router
  models: ModelProvider
  completions: CompletionProvider
  nextEdits: NextEditProvider
  health: Health
  status: vscode.StatusBarItem
  refresh: () => Promise<void>
}

export function activate(context: vscode.ExtensionContext): Api {
  const log = vscode.window.createOutputChannel("mmate", { log: true })
  const router = new Router({
    url: () => config().get<string>("url") || undefined,
    binary: () => resolveBinary(config().get<string>("binary")),
  })
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 90)
  status.command = "mmate.menu"
  status.name = "mmate"
  // Why the router's models could not be read, until they can.
  let unreachable: string | undefined
  const health = new Health(
    (m) => log.error(m),
    () => showStatus(),
  )
  const models = new ModelProvider(router)
  const completions = new CompletionProvider(router, health)
  const nextEdits = new NextEditProvider(router, health)

  // The completion model; "mmate completions off" while next edits still run, "mmate off" when both are off; a yellow
  // warning when the router or the requests fail.
  const showStatus = () => {
    const problem = unreachable ?? (health.failing ? health.lastError : undefined)
    const off = config().get<string>("completions.mode") === "off"
    const editsOff = config().get<string>("nextEdit.mode") === "off"
    const model = completions.modelInfo.currentModelId
    status.text = problem ? "$(warning) mmate" : off ? `$(sparkle) mmate ${editsOff ? "off" : "completions off"}` : `$(sparkle) ${model || "mmate"}`
    const what = off
      ? editsOff
        ? "Inline completions and next edit suggestions are off."
        : "Inline completions are off; next edit suggestions run."
      : `Inline completions from ${model}.`
    status.tooltip = `${problem ?? what} Click for options.`
    status.backgroundColor = problem ? new vscode.ThemeColor("statusBarItem.warningBackground") : undefined
    status.show()
  }

  const refresh = async () => {
    try {
      const p = await router.plan()
      completions.setModels(p.models, p.roles.completions)
      nextEdits.setModels(p.models, p.roles.nextEdit)
      unreachable = undefined
    } catch (e) {
      unreachable = (e as Error).message
      log.error(`Reading the models failed: ${unreachable}`)
    }
    showStatus()
    models.refresh()
  }

  const chooseModel = async (title: string, current: string | undefined) => {
    const pick = await vscode.window.showQuickPick(
      completions.modelInfo.models.map((m) => ({ label: m.name, description: m.id === current ? "current" : undefined, id: m.id })),
      { title, placeHolder: "Choose a model" },
    )
    return pick?.id
  }

  const commands: Record<string, (...args: never[]) => unknown> = {
    "mmate.refresh": refresh,
    "mmate.showLog": () => log.show(),
    "mmate.chooseModels": () => SettingsPanel.show(router, () => void refresh()),
    "mmate.useRecommended": async (): Promise<string[]> => {
      const p = await router.plan()
      const skipped = await apply(p.roles, rows(p))
      void vscode.window.showInformationMessage(
        skipped.length
          ? `mmate: set what VS Code knows; ${skipped.length} settings are not available here (is GitHub Copilot Chat installed?).`
          : "mmate: VS Code now uses the recommended models.",
      )
      await refresh()
      return skipped
    },
    "mmate.chooseCompletionModel": async () => {
      const id = await chooseModel("Model for inline completions", completions.modelInfo.currentModelId)
      if (id) await completions.setCurrentModelId(id)
    },
    "mmate.chooseNextEditModel": async () => {
      const id = await chooseModel("Model for next edit suggestions", nextEdits.modelHandle)
      if (id) await vscode.workspace.getConfiguration("mmate.nextEdit").update("model", id, vscode.ConfigurationTarget.Global)
    },
    // The status bar's menu.
    "mmate.menu": async () => {
      const off = config().get<string>("completions.mode") === "off"
      const items = [
        { label: "$(sparkle) Choose Completion Model", detail: completions.modelInfo.currentModelId, command: "mmate.chooseCompletionModel" },
        { label: "$(edit) Choose Next Edit Model", detail: nextEdits.modelHandle, command: "mmate.chooseNextEditModel" },
        { label: off ? "$(play) Turn Inline Completions On" : "$(debug-pause) Turn Inline Completions Off", command: "toggle" },
        { label: "$(comment-discussion) Choose Models for VS Code", detail: "Chat, its helpers, completions and next edits", command: "mmate.chooseModels" },
        { label: "$(refresh) Reload Models", command: "mmate.refresh" },
        { label: "$(output) Show Log", detail: health.lastError, command: "mmate.showLog" },
      ]
      const pick = await vscode.window.showQuickPick(items, { title: "mmate" })
      if (pick?.command === "toggle") await config().update("completions.mode", off ? undefined : "off", vscode.ConfigurationTarget.Global)
      else if (pick) await vscode.commands.executeCommand(pick.command)
    },
  }

  context.subscriptions.push(
    log,
    vscode.lm.registerLanguageModelChatProvider("mmate", models),
    registerCompletions(router, completions),
    registerNextEdits(nextEdits),
    status,
    { dispose: () => router.dispose() },
    ...Object.entries(commands).map(([name, run]) => vscode.commands.registerCommand(name, run)),
    completions.onDidChangeModelInfo(showStatus),
    vscode.workspace.onDidChangeConfiguration((e) => e.affectsConfiguration("mmate") && void refresh()),
  )
  void refresh()
  // The router may start after the editor, or change its models: look again now and then.
  const timer = setInterval(() => void refresh(), 60_000)
  context.subscriptions.push({ dispose: () => clearInterval(timer) })
  return { router, models, completions, nextEdits, health, status, refresh }
}

export function deactivate() {}
