import spawn, { type Options } from "nano-spawn"

/** Runs a program and waits for it. Never opens a console window: this runs inside an editor. */
export const run = (file: string, args: string[] = [], options: Options = {}) =>
  spawn(file, args, { windowsHide: true, ...options })

/** Starts a program that outlives the editor (the router) and does not wait for it. */
export function startDetached(file: string, args: string[]): { failed: () => string | undefined } {
  // Detached and hidden together: on Windows that gives the program an invisible console, which the console programs it
  // starts (a tool manager's shim, opencode) share, so none of them opens a window. Measured, not assumed: from a parent
  // with no console, `detached` + `windowsHide` has a hidden console, `windowsHide` alone has none.
  const child = spawn(file, args, { detached: true, windowsHide: true, stdin: "ignore", stdout: "ignore", stderr: "ignore" })
  let failed: string | undefined
  // The promise settles when the program exits, which for a router is long after we stopped caring, unless it never started.
  child.catch((e: Error) => (failed = e.message))
  void child.nodeChildProcess.then((p) => p.unref()).catch(() => {})
  return { failed: () => failed }
}
