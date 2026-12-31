import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join } from "node:path"
import { leaveCompletionsOff, recordedBinary, stateDir } from "../../src/state.ts"

test("the state folder follows the program's own rules", () => {
  expect(stateDir({ MMATE_STATE: "/x" })).toBe("/x")
  // The same folder on every system, not %LOCALAPPDATA%, which a Store program sees a copy of.
  expect(stateDir({ LOCALAPPDATA: "C:\L" })).toBe(join(homedir(), ".local", "state", "mmate"))
})

test("the binary mmate recorded is the one to start, and none recorded is no answer", () => {
  const dir = mkdtempSync(join(tmpdir(), "mmate-state-"))
  expect(recordedBinary(dir)).toBeUndefined()
  const binary = join(dir, "mmate.exe")
  writeFileSync(join(dir, "bin"), binary + "\n")
  // Removed since it was recorded.
  expect(recordedBinary(dir)).toBeUndefined()
  writeFileSync(binary, "")
  expect(recordedBinary(dir)).toBe(binary)
})

import { findOnPath, resolveBinary } from "../../src/state.ts"

test("mmate is found on the PATH the way a shell finds it", () => {
  const has = (...files: string[]) => (p: string) => files.includes(p)
  expect(findOnPath("mmate", { PATH: "/a:/b" }, "linux", has("/b/mmate"))).toBe("/b/mmate")
  expect(findOnPath("mmate", { PATH: "C:\\a;C:\\b", PATHEXT: ".EXE;.CMD" }, "win32", has("C:\\b\\mmate.exe"))).toBe("C:\\b\\mmate.exe")
  expect(findOnPath("mmate", { PATH: "/a" }, "linux", () => false)).toBeUndefined()
})

test("the PATH wins, except that a version manager's shim gives way to the recorded file", () => {
  expect(resolveBinary("custom", "/rec", "/bin/mmate")).toBe("custom")
  expect(resolveBinary(undefined, "/rec", "/bin/mmate")).toBe("/bin/mmate")
  expect(resolveBinary(undefined, "/rec", "C:\\mise\\shims\\mmate.exe")).toBe("/rec")
  expect(resolveBinary(undefined, null, "C:\\mise\\shims\\mmate.exe")).toBe("C:\\mise\\shims\\mmate.exe")
  expect(resolveBinary(undefined, "/rec", null)).toBe("/rec")
  expect(resolveBinary(undefined, null, null)).toBe("mmate")
})

test("installed for Claude Code only, what sends code as you type is turned off once, but not what you set", async () => {
  const dir = mkdtempSync(join(tmpdir(), "mmate-state-"))
  const written: string[] = []
  const settings = {
    inspect: (key: string) => (key === "nextEdit.mode" ? { globalValue: "with-copilot" } : {}),
    update: async (key: string, value: string) => void written.push(`${key}=${value}`),
  }
  const editor = () => {
    const state = new Map<string, boolean>()
    return { get: (key: string) => state.get(key), update: async (key: string, value: boolean) => void state.set(key, value) }
  }
  const code = editor()
  // Without the file, nothing is touched.
  await leaveCompletionsOff(settings, code, dir)
  expect(written).toEqual([])
  writeFileSync(join(dir, "vscode-completions-off"), "")
  await leaveCompletionsOff(settings, code, dir)
  // Turned on again from the status bar, which unsets it, it stays on.
  await leaveCompletionsOff(settings, code, dir)
  expect(written).toEqual(["completions.mode=off"])
  // Another editor has settings of its own.
  await leaveCompletionsOff(settings, editor(), dir)
  expect(written).toEqual(["completions.mode=off", "completions.mode=off"])
})
