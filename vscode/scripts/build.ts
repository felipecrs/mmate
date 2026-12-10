import { rmSync } from "node:fs"

rmSync("out", { recursive: true, force: true })

// The Rust core as WebAssembly, which both bundles load.
await Bun.$`bun scripts/wasm.ts`

// jsonc-parser's default entry is a UMD wrapper that a bundler cannot follow; its ES module build bundles cleanly.
const jsoncEsm: Bun.BunPlugin = {
  name: "jsonc-parser-esm",
  setup(build) {
    build.onResolve({ filter: /^jsonc-parser$/ }, () => ({ path: Bun.resolveSync("jsonc-parser/lib/esm/main.js", process.cwd()) }))
  },
}

// The extension is one minified file: every dependency is bundled, so the .vsix carries no node_modules.
const extension = await Bun.build({
  entrypoints: ["src/extension.ts"],
  outdir: "out",
  // CommonJS, like the browser bundle: the web extension host refuses a package of type "module".
  format: "cjs",
  target: "node",
  external: ["vscode"],
  minify: true,
  plugins: [jsoncEsm],
  throw: true,
})
console.log(`out/extension.js ${(extension.outputs[0]!.size / 1024).toFixed(1)} KiB`)

// The same extension for the web extension host (VS Code for the Web): one CommonJS file for a browser worker, with MMATE_WEB
// set so the part that needs a process and files (`src/desktop.ts`) is not in it.
const web = await Bun.build({
  entrypoints: ["src/extension.ts"],
  outdir: "out",
  naming: "web.js",
  format: "cjs",
  target: "browser",
  external: ["vscode"],
  minify: true,
  define: { "process.env.MMATE_WEB": '"1"' },
  plugins: [jsoncEsm],
  throw: true,
})
const webText = await web.outputs[0]!.text()
for (const node of ["child_process", "nano-spawn", "node:fs", "node:os"]) if (webText.includes(node)) throw new Error(`the web bundle still has ${node}`)
console.log(`out/web.js ${(web.outputs[0]!.size / 1024).toFixed(1)} KiB`)

// The tests that run inside a VS Code host are CommonJS, which Mocha loads.
const tests = [...new Bun.Glob("test/e2e/*.spec.ts").scanSync(".")]
if (tests.length) {
  await Bun.build({ entrypoints: tests, outdir: "out/e2e", naming: "[name].cjs", format: "cjs", target: "node", external: ["vscode"], plugins: [jsoncEsm], throw: true })
  console.log(`bundled ${tests.length} e2e test file(s)`)
}
