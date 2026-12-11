// Builds the Rust core for WebAssembly into `wasm/` (ignored by git): the module and the JavaScript that loads it.
//
//   bun scripts/wasm.ts
//
// Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` of the same version as the `wasm-bindgen` crate
// (Cargo.lock). `cargo install wasm-bindgen-cli --locked --version <that>` installs it; `mise install` does too.

import { existsSync, rmSync } from "node:fs"
import { resolve } from "node:path"

const root = resolve(import.meta.dir, "../..")
const out = resolve(import.meta.dir, "../wasm")

const locked = (await Bun.file(resolve(root, "Cargo.lock")).text()).match(/name = "wasm-bindgen"\nversion = "([^"]+)"/)?.[1]
const cli = Bun.which("wasm-bindgen")
if (!cli) {
  console.error(`wasm-bindgen is not installed: cargo install wasm-bindgen-cli --locked --version ${locked}`)
  process.exit(1)
}
const have = (await Bun.$`${cli} --version`.text()).trim().split(" ")[1]
if (have !== locked) {
  console.error(`wasm-bindgen ${have} is installed but Cargo.lock has ${locked}: cargo install wasm-bindgen-cli --locked --version ${locked} --force`)
  process.exit(1)
}

await Bun.$`cargo build -p mmate-wasm --release --target wasm32-unknown-unknown`.cwd(root)
rmSync(out, { recursive: true, force: true })
await Bun.$`${cli} --target web --out-dir ${out} ${resolve(root, "target/wasm32-unknown-unknown/release/mmate_wasm.wasm")}`.quiet()
const wasm = resolve(out, "mmate_wasm_bg.wasm")
if (!existsSync(wasm)) throw new Error("wasm-bindgen wrote no module")
console.log(`wasm/mmate_wasm_bg.wasm ${((await Bun.file(wasm).arrayBuffer()).byteLength / 1024).toFixed(0)} KiB`)
