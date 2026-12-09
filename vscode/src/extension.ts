import * as vscode from "vscode"
import { CompletionProvider, register as registerCompletions } from "./completions.ts"
import { NextEditProvider, register as registerNextEdits } from "./edits.ts"
import { Router } from "./mmate.ts"
import { SettingsPanel, apply, plan } from "./panel.ts"
import { resolveBinary } from "./state.ts"
import { ModelProvider } from "./provider.ts"

const config = () => vscode.workspace.getConfiguration("mmate")

/** What a test can reach: the pieces of the running extension. */
export interface Api {
  router: Router
  models: ModelProvider
  completions: CompletionProvider
  nextEdits: NextEditProvider
  refresh: () => Promise<void>
}

export function activate(context: vscode.ExtensionContext): Api {
  const router = new Router({
    url: () => config().get<string>("url") || undefined,
    binary: () => resolveBinary(config().get<string>("binary")),
  })
  const models = new ModelProvider(router)
  const completions = new CompletionProvider(router)
  const nextEdits = new NextEditProvider(router)
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 90)
  status.command = "mmate.settings"
  status.name = "mmate"

  const refresh = async () => {
    try {
      const p = await router.plan()
      completions.setModels(p.models, p.roles.completion)
      nextEdits.setModels(p.models, p.roles.nes)
      status.text = `$(sparkle) mmate ${p.models.length}`
      status.tooltip = `${p.models.length} models. Click for settings.`
      status.backgroundColor = undefined
    } catch (e) {
      status.text = "$(warning) mmate"
      status.tooltip = (e as Error).message
      status.backgroundColor = new vscode.ThemeColor("statusBarItem.warningBackground")
    }
    status.show()
    models.refresh()
  }

  context.subscriptions.push(
    vscode.lm.registerLanguageModelChatProvider("mmate", models),
    registerCompletions(router, completions),
    registerNextEdits(nextEdits),
    status,
    { dispose: () => router.dispose() },
    vscode.commands.registerCommand("mmate.refresh", refresh),
    vscode.commands.registerCommand("mmate.settings", () => SettingsPanel.show(router, () => void refresh())),
    vscode.commands.registerCommand("mmate.applyRecommended", async (): Promise<string[]> => {
      const skipped = await apply(await plan(router))
      void vscode.window.showInformationMessage(
        skipped.length
          ? `mmate: set what VS Code knows; ${skipped.length} settings are not available here (is GitHub Copilot Chat installed?).`
          : "mmate: VS Code now uses mmate's recommended models.",
      )
      await refresh()
      return skipped
    }),
    vscode.commands.registerCommand("mmate.pickCompletionModel", async () => {
      const pick = await vscode.window.showQuickPick(
        completions.modelInfo.models.map((m) => ({ label: m.name, description: m.id, id: m.id })),
        { placeHolder: "Model for inline completions" },
      )
      if (pick) await completions.setCurrentModelId(pick.id)
    }),
    vscode.workspace.onDidChangeConfiguration((e) => e.affectsConfiguration("mmate") && void refresh()),
  )
  void refresh()
  // The router may start after the editor, or change its models: look again now and then.
  const timer = setInterval(() => void refresh(), 60_000)
  context.subscriptions.push({ dispose: () => clearInterval(timer) })
  return { router, models, completions, nextEdits, refresh }
}

export function deactivate() {}
