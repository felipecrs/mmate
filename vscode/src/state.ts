import { readFileSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

/** mmate's state folder, as the program itself reckons it (`MMATE_STATE` wins). */
export function stateDir(env: NodeJS.ProcessEnv = process.env, platform = process.platform): string {
  if (env.MMATE_STATE) return env.MMATE_STATE
  if (platform === "win32") return join(env.LOCALAPPDATA ?? join(homedir(), "AppData", "Local"), "mmate")
  return join(homedir(), ".local", "state", "mmate")
}

/** Where `mmate install` recorded the program's own file. Starting that, and not a name on the PATH, matters on Windows:
 *  a tool manager's shim in the PATH runs another console program, which opens a console window of its own. */
export function recordedBinary(dir = stateDir()): string | undefined {
  try {
    return readFileSync(join(dir, "bin"), "utf8").trim() || undefined
  } catch {
    return undefined
  }
}
