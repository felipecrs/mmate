// Screenshots of every tab of the dashboard, with demo data that never changes.
//
//   bun scripts/screenshots.ts [dir]      (default: target/screenshots)
//
// The drawing code renders each screen to an HTML page (`cargo test --bin mmate screenshots`), and a
// headless Chrome or Edge turns each page into a PNG. Set BROWSER to use another one. Use the PNGs in
// a bug report or a pull request that changes how something looks, next to the "before" ones.

import { $ } from "bun"
import { existsSync } from "node:fs"
import { mkdtempSync, rmSync } from "node:fs"
import { readdir } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

const dir = resolve(process.argv[2] ?? "target/screenshots")

const candidates = [
  process.env.BROWSER,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  ...["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge"].map((n) => Bun.which(n)),
].filter((p): p is string => !!p && existsSync(p))
const browser = candidates[0]
if (!browser) {
  console.error("No Chrome, Chromium or Edge found: set BROWSER to one.")
  process.exit(1)
}

// An empty state folder: the routes in the header are what a new install has, not what this machine has.
rmSync(dir, { recursive: true, force: true })
const state = mkdtempSync(join(tmpdir(), "mmate-shots-"))
await $`cargo test --bin mmate screenshots`.env({ ...process.env, MMATE_SCREENSHOTS: dir, MMATE_STATE: state }).quiet()
rmSync(state, { recursive: true, force: true })

for (const file of (await readdir(dir)).filter((f) => f.endsWith(".html"))) {
  const page = resolve(dir, file)
  const [width, height] = (await Bun.file(page).text()).match(/name="size" content="(\d+),(\d+)"/)!.slice(1).map(Number)
  const png = page.replace(/\.html$/, ".png")
  await $`${browser} --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 --window-size=${width},${height} --screenshot=${png} ${"file:///" + page.replaceAll("\\", "/")}`.quiet()
  console.log(png)
}
