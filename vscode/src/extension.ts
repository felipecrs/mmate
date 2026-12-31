import * as vscode from "vscode"
import { CompletionProvider, register as registerCompletions } from "./completions.ts"
import { NextEditProvider, register as registerNextEdits } from "./edits.ts"
import { Health } from "./health.ts"
import type { Router } from "./mmate.ts"
import { Auto, type Mode } from "./backend.ts"
import { CoreBackend } from "./core.ts"
import { apply } from "./apply.ts"
import { rows } from "./settings.ts"
import { ModelProvider } from "./provider.ts"

const config = () => vscode.workspace.getConfiguration("mmate")

/** What a test can reach: the pieces of the running extension. */
export interface Api {
  backend: Auto
  core: CoreBackend
  /** Absent in a browser. */
  router?: Router
  models: ModelProvider
  completions: CompletionProvider
  nextEdits: NextEditProvider
  health: Health
  status: vscode.StatusBarItem
  refresh: () => Promise<void>
}

/** The key of a provider is kept in VS Code's secret storage; on the desktop the environment is a second place. */
const secretKey = (name: string) => `mmate.key.${name}`

export async function activate(context: vscode.ExtensionContext): Promise<Api> {
  const log = vscode.window.createOutputChannel("mmate", { log: true })
  // The browser bundle is built with MMATE_WEB set, which leaves this import (a process, files) out of it.
  const web = process.env.MMATE_WEB === "1"
  const desktop = web ? undefined : await import("./desktop.ts")
  const router = desktop && new desktop.Router({
    url: () => config().get<string>("url") || undefined,
    binary: () => desktop.resolveBinary(config().get<string>("binary")),
  })
  const core = new CoreBackend({
    web,
    warn: (m) => log.warn(m),
    wasm: async () => vscode.workspace.fs.readFile(vscode.Uri.joinPath(context.extensionUri, "wasm", "mmate_wasm_bg.wasm")),
    config: async () => {
      const inline = config().get<string>("config")
      if (inline?.trim()) return inline
      // The file mmate keeps, where there is a home folder to read it from.
      const home = !web && (process.env.HOME || process.env.USERPROFILE)
      if (!home) return ""
      try {
        return new TextDecoder().decode(await vscode.workspace.fs.readFile(vscode.Uri.file(`${home}/.config/mmate/config.jsonc`)))
      } catch {
        return ""
      }
    },
    secret: async (name) => (await context.secrets.get(secretKey(name))) || (!web ? process.env[name] : undefined),
  })
  const backend = new Auto(
    router,
    core,
    () => (config().get<string>("mode") as Mode) || "auto",
    (why) => log.warn(`No mmate router, so models are reached directly: ${why}`),
  )
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 90)
  status.command = "mmate.menu"
  status.name = "mmate"
  let dashboard: vscode.Terminal | undefined
  let told = false
  // Why the router's models could not be read, until they can.
  let unreachable: string | undefined
  const health = new Health(
    (m) => log.error(m),
    () => showStatus(),
  )
  const models = new ModelProvider(backend, (m) => log.warn(m))
  const completions = new CompletionProvider(backend, health)
  const nextEdits = new NextEditProvider(backend, health)

  // The completion model; "mmate completions off" while next edits still run, "mmate off" when both are off; a yellow
  // warning when the router or the requests fail.
  const showStatus = () => {
    const problem = unreachable ?? (health.failing ? health.lastError : undefined)
    const off = config().get<string>("completions.mode") === "off"
    const editsOff = config().get<string>("nextEdit.mode") === "off" || !!nextEdits.refused
    const model = completions.modelInfo.currentModelId
    status.text = problem ? "$(warning) mmate" : off ? `$(sparkle) mmate ${editsOff ? "off" : "completions off"}` : `$(sparkle) ${model || "mmate"}`
    const what = off
      ? editsOff
        ? "Inline completions and next edit suggestions are off."
        : "Inline completions are off; next edit suggestions run."
      : `Inline completions from ${model}.`
    status.tooltip = `${problem ?? what}${backend.using === "standalone" ? " Models are reached directly, without the mmate router." : ""} Click for options.`
    status.backgroundColor = problem ? new vscode.ThemeColor("statusBarItem.warningBackground") : undefined
    status.show()
  }

  const refresh = async () => {
    try {
      const p = await backend.plan()
      completions.setModels(p.models, p.roles.completions)
      nextEdits.setModels(p.models, p.roles.nextEdit)
      unreachable = undefined
    } catch (e) {
      unreachable = (e as Error).message
      log.error(`Reading the models failed: ${unreachable}`)
      // Nothing serves models: say so once, with the two ways to get some.
      if (/no models yet/i.test(unreachable) && !told) {
        told = true
        void vscode.window.showInformationMessage("mmate: there are no models yet.", "Add models", "Install mmate").then((pick) => {
          if (pick === "Add models") void vscode.commands.executeCommand("mmate.openConfig")
          else if (pick) void vscode.env.openExternal(vscode.Uri.parse("https://mmate.felipecrs.com/getting-started/"))
        })
      }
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
    // The dashboard is mmate itself, in a terminal in an editor tab: one interface for models, sessions, connections and
    // health, the same one outside VS Code.
    "mmate.openDashboard": () => {
      if (!desktop) return vscode.window.showInformationMessage("mmate: the dashboard is a terminal program. Run `mmate` in a terminal on your machine.")
      if (dashboard && dashboard.exitStatus === undefined) return dashboard.show()
      dashboard = vscode.window.createTerminal({
        name: "mmate",
        shellPath: desktop.resolveBinary(config().get<string>("binary")),
        iconPath: new vscode.ThemeIcon("sparkle"),
        location: { viewColumn: vscode.ViewColumn.Active },
      })
      dashboard.show()
    },
    "mmate.enableProposedApi": () => (desktop ? desktop.enableProposedApi(true) : vscode.window.showInformationMessage("mmate: next edit suggestions need VS Code on the desktop.")),
    // A provider's key, kept in VS Code's secret storage (the environment also works on the desktop).
    "mmate.setKey": async () => {
      const keys = await core.keys().catch((e: Error) => void vscode.window.showErrorMessage(`mmate: ${e.message}`))
      if (!keys) return
      const pick = await vscode.window.showQuickPick(
        keys.map((k) => ({ label: k.name, description: k.provider })),
        { title: "Store the key of a provider", placeHolder: "Which key?" },
      )
      if (!pick) return
      const key = await vscode.window.showInputBox({ title: pick.label, prompt: `The key for ${pick.description}`, password: true, ignoreFocusOut: true })
      if (key === undefined) return
      await (key ? context.secrets.store(secretKey(pick.label), key) : context.secrets.delete(secretKey(pick.label)))
      core.reload()
      await refresh()
    },
    "mmate.openConfig": () => vscode.commands.executeCommand("workbench.action.openSettings", "mmate.config"),
    "mmate.useRecommended": async (): Promise<string[]> => {
      const p = await backend.plan()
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
        { label: "$(dashboard) Open Dashboard", detail: "Models, sessions, connections and health", command: "mmate.openDashboard" },
        { label: "$(comment-discussion) Use Recommended Models", detail: "Chat, its helpers, completions and next edits", command: "mmate.useRecommended" },
        { label: "$(refresh) Reload Models", command: "mmate.refresh" },
        { label: "$(output) Show Log", detail: health.lastError, command: "mmate.showLog" },
      ]
      const pick = await vscode.window.showQuickPick(items, { title: "mmate" })
      if (pick?.command === "toggle") await config().update("completions.mode", off ? undefined : "off", vscode.ConfigurationTarget.Global)
      else if (pick) await vscode.commands.executeCommand(pick.command)
    },
  }

  // Settings that cannot be written leave them unregistered for this run: no code goes out that was not asked for.
  const unasked = await desktop?.leaveCompletionsOff(config(), context.globalState).then(
    () => false,
    (e: Error) => {
      log.warn(`Inline completions and next edit suggestions are not started: they could not be turned off in your settings: ${e.message}`)
      return true
    },
  )
  context.subscriptions.push(
    log,
    vscode.lm.registerLanguageModelChatProvider("mmate", models),
    ...(unasked ? [] : [registerCompletions(backend, completions), registerNextEdits(nextEdits)]),
    status,
    { dispose: () => backend.dispose() },
    ...Object.entries(commands).map(([name, run]) => vscode.commands.registerCommand(name, run)),
    completions.onDidChangeModelInfo(showStatus),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (!e.affectsConfiguration("mmate")) return
      core.reload()
      backend.reset()
      void refresh()
    }),
  )
  if (nextEdits.refused) log.warn(`No next edit suggestions: ${nextEdits.refused}`)
  void refresh()
  // The router may start after the editor, or change its models: look again now and then.
  const timer = setInterval(() => {
    // Without a router, look for one again: mmate may have been installed since.
    if (backend.using === "standalone") backend.reset()
    void refresh()
  }, 60_000)
  context.subscriptions.push({ dispose: () => clearInterval(timer) })
  return { backend, core, router, models, completions, nextEdits, health, status, refresh }
}

export function deactivate() {}
