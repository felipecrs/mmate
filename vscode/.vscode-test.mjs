import { defineConfig } from "@vscode/test-cli"

// Point VSCODE_TEST_EXECUTABLE at an installed VS Code to skip the download.
const installation = process.env.VSCODE_TEST_EXECUTABLE
  ? { useInstallation: { fromPath: process.env.VSCODE_TEST_EXECUTABLE } }
  : { version: "stable" }

export default defineConfig({
  label: "e2e",
  ...installation,
  files: ["out/e2e/*.spec.cjs"],
  // The proposed APIs the extension uses are allowed for it; no other extension takes part.
  launchArgs: ["--enable-proposed-api", "felipecrs.mmate", "--disable-extensions", "--disable-gpu"],
  mocha: { ui: "tdd", timeout: 60_000 },
})
