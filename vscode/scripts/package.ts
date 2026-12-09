import { copyFileSync, rmSync } from "node:fs"

// The .vsix the editor installs: the bundle, built fresh, with the repository's license beside it.
copyFileSync("../LICENSE", "LICENSE")
try {
  await Bun.$`bun scripts/build.ts`
  await Bun.$`bunx vsce package --no-dependencies --allow-missing-repository -o mmate.vsix`
} finally {
  rmSync("LICENSE", { force: true })
}
