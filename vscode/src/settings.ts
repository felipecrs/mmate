import { applyEdits, modify, parse } from "jsonc-parser"
import type { ModelInfo, PlannedSetting } from "./mmate.ts"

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
