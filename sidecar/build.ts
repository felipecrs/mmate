// Compiles server.ts into the executable dist/modmate-sidecar. Resolves `@opencode/ai` and `@opencode/schema` to the TypeScript sources of an opencode checkout, and
// the bare packages those sources import (`effect`, ...) to this folder's node_modules.
import { existsSync, readFileSync } from "node:fs"
import { join, resolve } from "node:path"

const root = resolve(process.env.OPENCODE_SOURCE ?? "D:/Repos/opencode")
const packages: Record<string, string> = {
  "@opencode/ai": join(root, "packages/ai"),
  "@opencode/schema": join(root, "packages/schema"),
}
if (!existsSync(packages["@opencode/ai"])) {
  console.error(`opencode sources not found at ${root}; set OPENCODE_SOURCE to a checkout`)
  process.exit(1)
}

const exportsOf = (dir: string): Record<string, string | { default?: string }> =>
  JSON.parse(readFileSync(join(dir, "package.json"), "utf8")).exports ?? {}

const target = (value: string | { default?: string } | undefined) =>
  typeof value === "string" ? value : value?.default

function resolveOpencode(specifier: string): string | undefined {
  const name = Object.keys(packages).find((p) => specifier === p || specifier.startsWith(`${p}/`))
  if (!name) return undefined
  const dir = packages[name]!
  const sub = `.${specifier.slice(name.length)}`
  const map = exportsOf(dir)
  let file = target(map[sub])
  if (!file && map["./*"]) file = target(map["./*"])?.replace("*", sub.slice(2))
  return file ? join(dir, file) : undefined
}

const resolver: Bun.BunPlugin = {
  name: "opencode-sources",
  setup(builder) {
    builder.onResolve({ filter: /^@opencode\/(ai|schema)(\/|$)/ }, (args) => {
      const path = resolveOpencode(args.path)
      return path ? { path } : undefined
    })
    // Bare imports from files outside this folder would otherwise look for node_modules next to them.
    builder.onResolve({ filter: /^(effect|@standard-schema|aws4fetch|google-auth-library|@smithy|@aws-sdk)(\/|$)/ }, (args) => {
      try {
        return { path: Bun.resolveSync(args.path, import.meta.dir) }
      } catch {
        return undefined
      }
    })
  },
}

const out = await Bun.build({
  entrypoints: ["./server.ts"],
  target: "bun",
  plugins: [resolver],
  // One executable with the Bun runtime inside, so nothing else has to be installed to run it.
  // trim drops what the sidecar never calls (needs a Bun that has it: canary today; older ones ignore it).
  minify: true,
  compile: { outfile: "./dist/modmate-sidecar", windows: { hideConsole: true }, trim: { remove: ["cli", "lint", "bundler", "test", "sqlite"] } },
})
if (!out.success) {
  for (const log of out.logs) console.error(log)
  process.exit(1)
}
console.log("built dist/modmate-sidecar")
