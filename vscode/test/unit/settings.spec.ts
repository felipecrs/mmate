import { expect, test } from "bun:test"
import { mergeSetting, withProposedApi } from "../../src/settings.ts"
import manifest from "../../package.json"

test("an object setting keeps the entries of other models and the fields of ours it does not set", () => {
  const existing = { other: { family: "keep" }, big: { thinkingInHistory: true } }
  expect(mergeSetting(existing, { big: { family: "claude-opus-4.8" }, quick: { family: "claude-haiku-4.5" } })).toEqual({
    other: { family: "keep" },
    big: { thinkingInHistory: true, family: "claude-opus-4.8" },
    quick: { family: "claude-haiku-4.5" },
  })
})

test("anything that is not an object on both sides is replaced", () => {
  expect(mergeSetting("Old (x)", "New (mmate)")).toBe("New (mmate)")
  expect(mergeSetting(undefined, { a: 1 })).toEqual({ a: 1 })
  expect(mergeSetting({ a: 1 }, "text")).toBe("text")
  expect(mergeSetting(["x"], ["y"])).toEqual(["y"])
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

test("a repository cannot set what runs a program or gets a key", () => {
  // VS Code takes these scopes from the user (or remote) settings only, never from a workspace.
  const scopes = Object.fromEntries(Object.entries(manifest.contributes.configuration.properties).map(([key, p]) => [key, (p as { scope?: string }).scope]))
  expect(scopes).toMatchObject({ "mmate.binary": "machine", "mmate.url": "machine", "mmate.mode": "machine", "mmate.config": "application" })
})
