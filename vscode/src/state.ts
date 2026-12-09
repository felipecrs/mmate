import { existsSync, readFileSync } from "node:fs"
import { homedir } from "node:os"
import { join, posix, win32 } from "node:path"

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

/** The first `name` program on the PATH, as the shell would find it (`PATHEXT` on Windows). */
export function findOnPath(
  name: string,
  env: NodeJS.ProcessEnv = process.env,
  platform = process.platform,
  exists: (path: string) => boolean = (p) => existsSync(p),
): string | undefined {
  const { join } = platform === "win32" ? win32 : posix
  const sep = platform === "win32" ? ";" : ":"
  const exts = platform === "win32" ? (env.PATHEXT ?? ".EXE;.CMD;.BAT").split(";").map((e) => e.toLowerCase()) : [""]
  for (const dir of (env.PATH ?? env.Path ?? "").split(sep).filter(Boolean)) {
    for (const ext of exts) {
      const candidate = join(dir, name + ext)
      if (exists(candidate)) return candidate
    }
  }
  return undefined
}

/** Which program starts the router: the setting, else `mmate` on the PATH, else the file `mmate install` recorded.
 *  A version manager's shim (a folder called `shims`) runs another console program that opens a window of its own, so a
 *  shim on the PATH gives way to the recorded file when there is one. */
export function resolveBinary(configured: string | undefined, recorded: string | null | undefined = recordedBinary(), onPath: string | null | undefined = findOnPath("mmate")): string {
  if (configured) return configured
  const viaShim = !!onPath && /[\\/]shims[\\/][^\\/]*$/.test(onPath)
  if (onPath && !(viaShim && recorded)) return onPath
  return recorded ?? "mmate"
}
