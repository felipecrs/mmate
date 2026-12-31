import { existsSync, readFileSync } from "node:fs"
import { homedir } from "node:os"
import { join, posix, win32 } from "node:path"

/** mmate's state folder, as the program itself reckons it (`MMATE_STATE` wins). */
export function stateDir(env: NodeJS.ProcessEnv = process.env): string {
  return env.MMATE_STATE || join(homedir(), ".local", "state", "mmate")
}

/** `mmate install claude-vscode` installs this extension for someone who asked only for Claude Code, and says so with a
 *  file in the state folder: then what would send code as you type is turned off, where you have not set it.
 *  Done once in each editor. The file stays, as VS Code and VS Code Insiders each have settings of their own. */
export async function leaveCompletionsOff(
  settings: { inspect(key: string): { globalValue?: unknown } | undefined; update(key: string, value: string, global: true): PromiseLike<void> },
  done: { get(key: string): unknown; update(key: string, value: boolean): PromiseLike<void> },
  dir = stateDir(),
): Promise<void> {
  if (done.get("completionsLeftOff") || !existsSync(join(dir, "vscode-completions-off"))) return
  for (const key of ["completions.mode", "nextEdit.mode"]) {
    if (settings.inspect(key)?.globalValue === undefined) await settings.update(key, "off", true)
  }
  await done.update("completionsLeftOff", true)
}

/** Where `mmate install` recorded the program's own file. Starting that, and not a name on the PATH, matters on Windows:
 *  a tool manager's shim in the PATH runs another console program, which opens a console window of its own. */
export function recordedBinary(dir = stateDir()): string | undefined {
  try {
    const path = readFileSync(join(dir, "bin"), "utf8").trim()
    // A version that was removed since it was recorded is no use to anyone.
    return path && existsSync(path) ? path : undefined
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
