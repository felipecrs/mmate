import { afterAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Router } from "../../src/mmate.ts"
import { run } from "../../src/run.ts"

// The extension's view of a real router: `mmate attach` started from a temporary state folder on a private port. Needs
// the program: MMATE_BIN names it (`cargo build`, then target/debug/mmate), and the test is skipped without it.
const bin = process.env.MMATE_BIN
const dir = mkdtempSync(join(tmpdir(), "mmate-unit-"))
const env = { ...process.env, MMATE_STATE: dir, MMATE_CONFIG: join(dir, "config.jsonc") }

afterAll(async () => {
  if (bin) await run(bin, ["stop"], { env }).catch(() => {})
  rmSync(dir, { recursive: true, force: true })
})

test.skipIf(!bin)("the plan names a model for every role the extension reads, labelled with its model", async () => {
  const port = 18700 + Math.floor(Math.random() * 200)
  writeFileSync(
    env.MMATE_CONFIG,
    JSON.stringify({
      listen: { port },
      auditLog: "",
      sources: { codex: false },
      providers: { gw: { api: "messages", baseUrl: "http://127.0.0.1:9" } },
      models: { big: { provider: "gw", id: "z-ai/glm-5", name: "GLM-5", context: 200000, reasoning: { levels: ["low", "high"], off: "none" } }, quick: { provider: "gw", id: "gemini-3-flash" } },
    }),
  )
  Object.assign(process.env, { MMATE_STATE: env.MMATE_STATE, MMATE_CONFIG: env.MMATE_CONFIG })
  const router = new Router({ url: () => undefined, binary: () => bin! })
  try {
    const plan = await router.plan()
    expect(plan.roles.completions).toBe("quick")
    expect(plan.roles.nextEdit).toBe("quick")
    expect(plan.models.map((m) => m.label)).toEqual(["GLM-5 · big", "gemini-3-flash · quick"])
    // The effort menu's levels, and whether thinking can be off; none for a model without a reasoning setup.
    expect(plan.models.map((m) => m.reasoning)).toEqual([{ levels: ["low", "high"], off: true }, null])
    // The extension's own model settings would only repeat the roles: the plan leaves them out.
    expect(plan.settings.find((s) => s.key === "mmate.completions.model")).toBeUndefined()
    expect(plan.settings.find((s) => s.key === "chat.defaultModel")?.value).toBe("GLM-5 · big (mmate)")
  } finally {
    router.dispose()
  }
}, 60_000)
