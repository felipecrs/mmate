import { closeSync, mkdirSync, openSync, readFileSync } from "node:fs"
import { dirname } from "node:path"
import spawn, { type Options } from "nano-spawn"

/** Runs a program and waits for it. Never opens a console window: this runs inside an editor. */
export const run = (file: string, args: string[] = [], options: Options = {}) =>
  spawn(file, args, { windowsHide: true, ...options })

/** Starts a program that outlives the editor (the router) and does not wait for it. Its output goes to `log`, whose end
 *  explains a start that failed. */
export function startDetached(file: string, args: string[], log: string): { failed: () => string | undefined; output: () => string } {
  mkdirSync(dirname(log), { recursive: true })
  const fd = openSync(log, "a")
  // Detached and hidden together: on Windows that gives the program an invisible console, which the console programs it
  // starts (a tool manager's shim, opencode) share, so none of them opens a window. Measured, not assumed: from a parent
  // with no console, `detached` + `windowsHide` has a hidden console, `windowsHide` alone has none.
  const child = spawn(file, args, { detached: true, windowsHide: true, stdin: "ignore", stdout: fd, stderr: fd })
  let failed: string | undefined
  // The promise settles when the program exits, which for a router is long after we stopped caring, unless it never started.
  child.catch((e: Error) => (failed = e.message))
  void child.nodeChildProcess.then((p) => p.unref()).catch(() => {})
  // The child has its own copy of the file handle.
  setTimeout(() => closeSync(fd), 1000).unref()
  return {
    failed: () => failed,
    output: () => {
      try {
        return readFileSync(log, "utf8").trim().split("\n").slice(-4).join(" | ")
      } catch {
        return ""
      }
    },
  }
}
