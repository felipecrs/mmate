import { applyEdits, modify, parse } from "jsonc-parser"
import type { ModelInfo, Plan, PlannedSetting } from "./mmate.ts"

export const EXTENSION_ID = "felipecrs.mmate"

/** An object setting's new value: what the file already has, with ours put over it entry by entry, so entries of other models
 *  stay. Anything else is replaced. The same rule `mmate vscode settings --apply` follows. */
export function mergeSetting(existing: unknown, wanted: unknown): unknown {
  const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v)
  if (!isObject(existing) || !isObject(wanted)) return wanted
  const merged: Record<string, unknown> = { ...existing }
  for (const [key, value] of Object.entries(wanted)) {
    merged[key] = isObject(merged[key]) && isObject(value) ? { ...(merged[key] as object), ...value } : value
  }
  return merged
}

/** The extension's own model settings. Empty, each follows the router's model for its job (`roles`), so the router
 *  leaves them out of its plan when they would only repeat it, and writing the recommendation clears them. */
const OWN: Record<string, { role: string; label: string }> = {
  "mmate.completions.model": { role: "completions", label: "Inline completions" },
  "mmate.nextEdit.model": { role: "nextEdit", label: "Next edit suggestions" },
}

/** The plan's settings, with a row for each of the extension's own model settings the plan left out, so the panel and
 *  "Use Recommended Models" still cover those jobs. */
export function rows(p: Plan): PlannedSetting[] {
  const missing = Object.entries(OWN).filter(([key, o]) => p.roles[o.role] && !p.settings.some((s) => s.key === key))
  return [...p.settings, ...missing.map(([key, o]) => ({ key, label: o.label, detail: p.roles[o.role]!, value: p.roles[o.role] }))]
}

/** What a setting means: an empty own model setting is the router's model for the job. */
export const effective = (roles: Plan["roles"], key: string, now: unknown): unknown => {
  const own = OWN[key]
  return now ?? (own && roles[own.role])
}

/** What to write for a setting: nothing for an own model setting that would only repeat the router's model, so a later
 *  change to the router's roles reaches it. */
export const toWrite = (roles: Plan["roles"], s: PlannedSetting): unknown => {
  const own = OWN[s.key]
  return own && s.value === roles[own.role] ? undefined : s.value
}

/** Whether writing `wanted` would leave the setting as it is: the panel's "recommended" mark. */
export const isSet = (now: unknown, wanted: unknown): boolean => now !== undefined && JSON.stringify(mergeSetting(now, wanted)) === JSON.stringify(now)

/** Whether a planned setting names one model (its `detail`), so the panel can offer the others in its place. */
export const choosable = (s: PlannedSetting, models: ModelInfo[]): boolean => typeof s.value === "string" && models.some((m) => m.handle === s.detail)

/** A planned setting's value for another model, in the form the router wrote it: the model itself (`mmate.*`), or its
 *  label in the text VS Code shows (`GLM-5 · custom/big (mmate)`). */
export function valueFor(s: PlannedSetting, models: ModelInfo[], handle: string): string | undefined {
  if (s.value === s.detail) return handle
  const planned = models.find((m) => m.handle === s.detail)
  const chosen = models.find((m) => m.handle === handle)
  return planned && chosen && typeof s.value === "string" ? s.value.replace(planned.label, chosen.label) : undefined
}

/** `argv.json` with the extension added to (or taken out of) `enable-proposed-api`, comments kept. */
export function withProposedApi(text: string, on: boolean): string {
  const current = (parse(text || "{}") as { "enable-proposed-api"?: string[] })["enable-proposed-api"] ?? []
  const next = on ? [...new Set([...current, EXTENSION_ID])] : current.filter((id) => id !== EXTENSION_ID)
  if (next.length === current.length && next.every((id, i) => id === current[i])) return text
  return applyEdits(text || "{}", modify(text || "{}", ["enable-proposed-api"], next, { formattingOptions: { insertSpaces: true, tabSize: 2 } }))
}
