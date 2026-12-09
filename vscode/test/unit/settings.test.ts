import { expect, test } from "bun:test"
import type { Plan } from "../../src/mmate.ts"
import { recommended, withProposedApi } from "../../src/settings.ts"

const model = (handle: string, name: string, family: string) => ({ handle, id: handle, name, family, provider: "p", context: 1000, maxOutput: 100, vision: true })
const plan: Plan = {
  roles: { ask: "big", implement: "big", explore: "quick", search: "quick", execution: "quick", completion: "quick" },
  models: [model("big", "Big", "claude-opus-4.8"), model("quick", "Quick", "claude-haiku-4.5")],
}

test("each job gets its setting, written the way VS Code reads a model", () => {
  const byKey = Object.fromEntries(recommended(plan).map((c) => [c.key, c.value]))
  expect(byKey["chat.defaultModel"]).toBe("Big (mmate)")
  expect(byKey["chat.exploreAgent.defaultModel"]).toBe("Quick (mmate)")
  expect(byKey["github.copilot.chat.askAgent.model"]).toBe("Big (mmate)")
  expect(byKey["github.copilot.chat.exploreAgent.model"]).toBe("Quick (mmate)")
  expect(byKey["mmate.completions.model"]).toBe("quick")
  expect(byKey["github.copilot.chat.modelCapabilityOverrides"]).toEqual({ big: { family: "claude-opus-4.8" }, quick: { family: "claude-haiku-4.5" } })
})

test("overrides already there are kept", () => {
  const c = recommended(plan, { overrides: { other: { family: "x" }, big: { thinkingInHistory: true } } }).find((c) => c.key.endsWith("modelCapabilityOverrides"))!
  expect(c.value).toEqual({ other: { family: "x" }, big: { thinkingInHistory: true, family: "claude-opus-4.8" }, quick: { family: "claude-haiku-4.5" } })
})

test("argv.json gets the extension once, keeps its comments and gives it up again", () => {
  const original = '{\n  // my flags\n  "disable-hardware-acceleration": true\n}\n'
  const on = withProposedApi(original, true)
  expect(on).toContain("// my flags")
  expect(JSON.parse(on.replace(/\/\/.*$/gm, ""))["enable-proposed-api"]).toEqual(["felipecrs.mmate"])
  expect(withProposedApi(on, true)).toBe(on)
  expect(JSON.parse(withProposedApi(on, false).replace(/\/\/.*$/gm, ""))["enable-proposed-api"]).toEqual([])
  expect(JSON.parse(withProposedApi("", true))["enable-proposed-api"]).toEqual(["felipecrs.mmate"])
})
