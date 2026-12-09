import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { recordedBinary, stateDir } from "../../src/state.ts"

test("the state folder follows the program's own rules", () => {
  expect(stateDir({ MMATE_STATE: "/x" }, "linux")).toBe("/x")
  expect(stateDir({ LOCALAPPDATA: "C:\L" }, "win32")).toBe(join("C:\L", "mmate"))
})

test("the binary mmate recorded is the one to start, and none recorded is no answer", () => {
  const dir = mkdtempSync(join(tmpdir(), "mmate-state-"))
  expect(recordedBinary(dir)).toBeUndefined()
  writeFileSync(join(dir, "bin"), "C:\Users\me\.cargo\bin\mmate.exe\n")
  expect(recordedBinary(dir)).toBe("C:\Users\me\.cargo\bin\mmate.exe")
})
