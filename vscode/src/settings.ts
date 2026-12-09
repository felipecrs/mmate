import { applyEdits, modify, parse } from "jsonc-parser"
import type { ModelInfo, Plan } from "./mmate.ts"

/** The vendor id of the language model provider: VS Code writes a model as `Name (vendor)` in its settings. */
export const VENDOR = "mmate"
export const EXTENSION_ID = "felipecrs.mmate"

export interface Change {
  key: string
  label: string
  detail: string
  value: unknown
}

const label = (m: ModelInfo | undefined, handle: string) => `${m?.name ?? handle} (${VENDOR})`

/** The VS Code settings that point a job at a model, and what mmate recommends for each. These are spread over
 *  several Copilot Chat settings that nobody keeps up by hand. */
const ROLE_SETTINGS: [role: string, key: string, text: string][] = [
  ["ask", "chat.defaultModel", "Default chat model"],
  ["ask", "github.copilot.chat.askAgent.model", "Ask agent"],
  ["implement", "github.copilot.chat.implementAgent.model", "Implementation after planning"],
  ["explore", "chat.exploreAgent.defaultModel", "Explore agent (VS Code)"],
  ["explore", "github.copilot.chat.exploreAgent.model", "Explore subagent"],
  ["search", "github.copilot.chat.searchSubagent.model", "Search subagent"],
  ["execution", "github.copilot.chat.executionSubagent.model", "Execution subagent"],
]

export function recommended(plan: Plan, existing: { overrides?: Record<string, unknown> } = {}): Change[] {
  const byHandle = new Map(plan.models.map((m) => [m.handle, m]))
  const out: Change[] = []
  for (const [role, key, text] of ROLE_SETTINGS) {
    const handle = plan.roles[role]
    if (handle) out.push({ key, label: text, detail: handle, value: label(byHandle.get(handle), handle) })
  }
  const completion = plan.roles.completion
  if (completion) out.push({ key: "mmate.completions.model", label: "Inline completions", detail: completion, value: completion })
  // Each model answers as its known family, so Copilot Chat gives it that family's prompts and tools.
  const overrides = { ...(existing.overrides ?? {}) }
  for (const m of plan.models) overrides[m.handle] = { ...(overrides[m.handle] as object | undefined), family: m.family }
  out.push({ key: "github.copilot.chat.modelCapabilityOverrides", label: "Model families", detail: `${plan.models.length} models`, value: overrides })
  return out
}

/** `argv.json` with the extension added to (or taken out of) `enable-proposed-api`, comments kept. */
export function withProposedApi(text: string, on: boolean): string {
  const current = (parse(text || "{}") as { "enable-proposed-api"?: string[] })["enable-proposed-api"] ?? []
  const next = on ? [...new Set([...current, EXTENSION_ID])] : current.filter((id) => id !== EXTENSION_ID)
  if (next.length === current.length && next.every((id, i) => id === current[i])) return text
  return applyEdits(text || "{}", modify(text || "{}", ["enable-proposed-api"], next, { formattingOptions: { insertSpaces: true, tabSize: 2 } }))
}
