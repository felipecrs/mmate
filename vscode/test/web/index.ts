// Runs inside the web extension host (a browser worker, `--extensionDevelopmentKind=web`): the extension's `browser` bundle,
// the WebAssembly core and `fetch`, with no Node. `scripts/web-test.ts` starts it against a provider it serves.
import * as vscode from "vscode"

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export async function run(): Promise<void> {
  if (typeof process !== "undefined") throw new Error("this is not a web extension host: `process` exists")
  const extension = vscode.extensions.getExtension("felipecrs.mmate")
  if (!extension) throw new Error("the extension is not loaded")
  await extension.activate()
  let models: vscode.LanguageModelChat[] = []
  for (let i = 0; i < 50 && !models.some((m) => m.id === "solo"); i++) {
    models = await vscode.lm.selectChatModels({ vendor: "mmate" })
    if (!models.some((m) => m.id === "solo")) await sleep(200)
  }
  const model = models.find((m) => m.id === "solo")
  if (!model) throw new Error(`the model of mmate.config did not appear: ${JSON.stringify(models.map((m) => m.id))}`)
  const reply = await model.sendRequest([vscode.LanguageModelChatMessage.User("hi")], {}, new vscode.CancellationTokenSource().token)
  let text = ""
  for await (const part of reply.stream) if (part instanceof vscode.LanguageModelTextPart) text += part.value
  if (text !== "hello from the web") throw new Error(`the reply was ${JSON.stringify(text)}`)
  // A tool's image too: this host has no Node `Buffer` to encode it with.
  const shot = [
    vscode.LanguageModelChatMessage.User("look"),
    vscode.LanguageModelChatMessage.Assistant([new vscode.LanguageModelToolCallPart("c1", "screenshot", {})]),
    vscode.LanguageModelChatMessage.User([new vscode.LanguageModelToolResultPart("c1", [vscode.LanguageModelDataPart.image(new Uint8Array([137, 80, 78, 71]), "image/png")])]),
  ]
  for await (const _ of (await model.sendRequest(shot, {}, new vscode.CancellationTokenSource().token)).stream);
  console.log("web extension host: the model answered through the WebAssembly core")
}
