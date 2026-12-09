import spawn, { type Options } from "nano-spawn"

/** Runs a program and waits for it. Never opens a console window: this runs inside an editor. */
export const run = (file: string, args: string[] = [], options: Options = {}) =>
  spawn(file, args, { windowsHide: true, ...options })
