import spawn, { type Options } from "nano-spawn"

/** Runs a program and waits for it. Never opens a console window: this runs inside an editor. */
export const run = (file: string, args: string[] = [], options: Options = {}) =>
  spawn(file, args, { windowsHide: true, ...options })

/** Starts a program that outlives the editor (the router) and does not wait for it. */
export function startDetached(file: string, args: string[]): void {
  const child = spawn(file, args, { detached: true, windowsHide: true, stdin: "ignore", stdout: "ignore", stderr: "ignore" })
  // The promise settles when the program exits, which is long after we stopped caring.
  child.catch(() => {})
  void child.nodeChildProcess.then((p) => p.unref()).catch(() => {})
}
