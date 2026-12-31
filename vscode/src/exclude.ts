import * as vscode from "vscode"

/** Whether `mmate.exclude` leaves a file out, which by default is one that holds secrets: its text goes to no model as
 *  history or context, and it gets no suggestions. */
export const excluded = (document: vscode.TextDocument) =>
  Object.entries(vscode.workspace.getConfiguration("mmate").get<Record<string, boolean>>("exclude") ?? {}).some(
    ([pattern, on]) => on && vscode.languages.match({ pattern }, document) > 0,
  )
