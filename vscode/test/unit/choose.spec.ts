import { expect, mock, test } from "bun:test"
import { Health } from "../../src/health.ts"
import type { Plan } from "../../src/mmate.ts"
import { choosable, effective, isSet, rows, toWrite, valueFor } from "../../src/settings.ts"

// `GET /__vscode/plan` as the router answers it (captured from `mmate start` with two custom models), trimmed to the rows used here.
// The extension's own model settings are not in it: they would only repeat `roles`.
const PLAN: Plan = {
  roles: { chat: "custom/big", completions: "custom/quick", nextEdit: "custom/quick" },
  models: [
    { handle: "custom/big", id: "z-ai/glm-5", name: "GLM-5", label: "GLM-5 · custom/big", family: "glm-5", provider: "gw", context: 200000, maxOutput: 32768, vision: true },
    { handle: "custom/quick", id: "gemini-3-flash", name: null, label: "gemini-3-flash · custom/quick", family: "gemini-3-flash", provider: "gw", context: 100000, maxOutput: null, vision: true },
  ],
  settings: [
    { key: "chat.defaultModel", label: "Default chat model", detail: "custom/big", value: "GLM-5 · custom/big (mmate)" },
    { key: "github.copilot.chat.modelCapabilityOverrides", label: "Model families", detail: "", value: { "custom/big": { family: "glm-5" } } },
  ],
}
const [chat, families, completion, nextEdit] = rows(PLAN) as [Plan["settings"][0], Plan["settings"][0], Plan["settings"][0], Plan["settings"][0]]

test("the panel lists the completion and next edit models the plan left out, and writes nothing for the router's model", () => {
  expect([completion, nextEdit].map((s) => [s.key, s.detail])).toEqual([
    ["mmate.completions.model", "custom/quick"],
    ["mmate.nextEdit.model", "custom/quick"],
  ])
  // An older router that still sends the row: it is not doubled.
  expect(rows({ ...PLAN, settings: [...PLAN.settings, completion] }).filter((s) => s.key === completion.key)).toHaveLength(1)
  expect(toWrite(PLAN.roles, completion)).toBeUndefined()
  expect(toWrite(PLAN.roles, { ...completion, value: "custom/big" })).toBe("custom/big")
  expect(toWrite(PLAN.roles, chat)).toBe(chat.value)
  // Empty means the router's model, so it reads as recommended; a chosen model does not.
  expect(isSet(effective(PLAN.roles, completion.key, undefined), completion.value)).toBe(true)
  expect(isSet(effective(PLAN.roles, completion.key, "custom/big"), completion.value)).toBe(false)
  expect(effective(PLAN.roles, chat.key, undefined)).toBeUndefined()
})

test("another model's value keeps the form the router wrote: a label for chat, the model for mmate's own settings", () => {
  expect(valueFor(chat, PLAN.models, "custom/quick")).toBe("gemini-3-flash · custom/quick (mmate)")
  expect(valueFor(completion, PLAN.models, "custom/big")).toBe("custom/big")
  expect(valueFor(chat, PLAN.models, "custom/gone")).toBeUndefined()
  expect([chat, completion, families].map((s) => choosable(s, PLAN.models))).toEqual([true, true, false])
})

test("a setting is marked recommended when writing it would change nothing, merged as it is written", () => {
  expect(isSet("GLM-5 · custom/big (mmate)", chat.value)).toBe(true)
  expect(isSet("gemini-3-flash · custom/quick (mmate)", chat.value)).toBe(false)
  expect(isSet(undefined, chat.value)).toBe(false)
  // Other models' entries stay when the overrides are written, so they do not make the setting differ.
  expect(isSet({ "custom/big": { family: "glm-5" }, "oc/x": { family: "y" } }, families.value)).toBe(true)
  expect(isSet({ "custom/big": { family: "other" } }, families.value)).toBe(false)
})

test("three failures in a row turn the status yellow, one success clears it", () => {
  const logged: string[] = []
  let changes = 0
  const health = new Health((m) => logged.push(m), () => changes++)
  health.fail("Inline completion", new Error("mmate: 401 NOPE_KEY is not set"))
  health.fail("Inline completion", new Error("x"))
  expect(health.failing).toBe(false)
  expect(changes).toBe(0)
  health.fail("Next edit suggestion", new Error("mmate: 429"))
  expect(health.failing).toBe(true)
  expect(health.lastError).toBe("Next edit suggestion failed: mmate: 429")
  expect(logged).toHaveLength(3)
  health.ok()
  expect([health.failing, health.lastError, changes]).toEqual([false, undefined, 2])
})

// The providers read their model from VS Code's settings: a stand-in for the `vscode` module holds them.
const settings: Record<string, unknown> = {}
mock.module("vscode", () => ({
  workspace: { getConfiguration: (section: string) => ({ get: (key: string) => settings[`${section}.${key}`] }) },
  EventEmitter: class {
    event = () => ({ dispose() {} })
    fire() {}
  },
}))

test("the completion and next edit models are the settings when set, the router's recommendation otherwise", async () => {
  const { CompletionProvider } = await import("../../src/completions.ts")
  const { NextEditProvider } = await import("../../src/edits.ts")
  const health = new Health(() => {}, () => {})
  const completions = new CompletionProvider({} as never, health)
  const edits = new NextEditProvider({} as never, health)
  completions.setModels(PLAN.models, PLAN.roles.completions)
  edits.setModels(PLAN.models, PLAN.roles.nextEdit)
  expect([completions.modelInfo.currentModelId, edits.modelHandle]).toEqual(["custom/quick", "custom/quick"])
  settings["mmate.completions.model"] = "custom/big"
  settings["mmate.nextEdit.model"] = "custom/big"
  completions.setModels(PLAN.models, PLAN.roles.completions)
  edits.setModels(PLAN.models, PLAN.roles.nextEdit)
  expect([completions.modelInfo.currentModelId, edits.modelHandle]).toEqual(["custom/big", "custom/big"])
})
