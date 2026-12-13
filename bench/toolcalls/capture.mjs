// Records what the Claude Code on the PATH sends to the API: its system prompt and its built-in tools.
// A stub server answers "ok"; no model is involved. Writes bench/toolcalls/.capture/claude-code.json
// (git-ignored: it holds Anthropic's text). Run it with `node bench/toolcalls/capture.mjs`.
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, execFileSync } from "node:child_process";

const root = path.resolve(import.meta.dirname, "../..");
const dir = path.join(root, "bench/toolcalls/.capture");
// Outside any repository: inside one, Claude Code adds that repository's instructions and git status.
// (A temp folder can sit under a repository too, such as a dotfiles one in the home folder; the root of the
// drive does not, and the check below refuses a capture that picked one up.)
const scratch = (() => {
  for (const base of [path.parse(root).root, os.tmpdir()]) {
    try { return fs.mkdtempSync(path.join(base, "mmate-capture-")); } catch {}
  }
  throw new Error("no folder to run in");
})();
const cwd = path.join(scratch, "app");
fs.mkdirSync(cwd, { recursive: true });
fs.mkdirSync(dir, { recursive: true });
const version = execFileSync("claude --version", { shell: true }).toString().trim();

const seen = [];
const server = http.createServer((req, res) => {
  let b = "";
  req.on("data", (d) => (b += d));
  req.on("end", () => {
    if (req.method === "POST" && req.url.startsWith("/v1/messages") && !req.url.includes("count_tokens")) {
      const body = JSON.parse(b);
      seen.push(body);
      const events = [
        { type: "message_start", message: { id: "msg_1", type: "message", role: "assistant", model: body.model, content: [], stop_reason: null, usage: { input_tokens: 1, output_tokens: 1 } } },
        { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
        { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ok" } },
        { type: "content_block_stop", index: 0 },
        { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 1 } },
        { type: "message_stop" },
      ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const e of events) res.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
      res.end();
    } else {
      res.writeHead(200, { "content-type": "application/json" });
      res.end("{}");
    }
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;

// The full tool set, without the user's MCP servers and settings (--bare would cut it to four tools).
// An outer Claude Code (the desktop app) leaves variables that change the entry point and its tools.
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(CLAUDE|ANTHROPIC)/i.test(k)));
const child = spawn("claude -p hi --model claude-sonnet-5-5 --strict-mcp-config --setting-sources project", {
  cwd,
  shell: true,
  env: { ...env, ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`, ANTHROPIC_API_KEY: "sk-ant-bench-stub" },
  stdio: "ignore",
});
await new Promise((r) => child.on("exit", r));
server.close();

// The main agent's request is the one with the most tools.
const main = seen.sort((a, b) => (b.tools?.length ?? 0) - (a.tools?.length ?? 0))[0];
if (!main?.tools?.length) throw new Error(`Claude Code sent no request with tools (${seen.length} requests)`);

// What goes to a provider is neutral: the folder, the home folder and the user name are replaced, and the
// first user message keeps its context blocks (the environment, with the working directory) but not the prompt.
const asBlocks = (c) => (Array.isArray(c) ? c : [{ type: "text", text: c }]);
const blocks = main.messages[0].content;
const context = asBlocks(blocks).slice(0, -1);
// Claude Code sends the environment (the working directory, the platform, the shell) as a message of its own.
const environment = main.messages.filter((m) => m.role === "system").flatMap((m) => asBlocks(m.content));
const raw = [...main.system, ...context, ...environment].map((b) => b.text ?? "").join("\n");
const real = raw.match(/Primary working directory: (.+)/)?.[1]?.trim() ?? fs.realpathSync.native(cwd);
const win = process.platform === "win32";
const [neutral, neutralHome] = win ? ["C:\\work\\app", "C:\\Users\\dev"] : ["/work/app", "/home/dev"];
const slashed = (p) => p.replaceAll("\\", "/");
const clean = (t) =>
  [[cwd, neutral], [real, neutral], [slashed(real), slashed(neutral)], [slashed(cwd), slashed(neutral)],
   [real.replace(/[^a-zA-Z0-9]/g, "-"), "C--work-app"], [os.homedir(), neutralHome], [slashed(os.homedir()), slashed(neutralHome)],
   [os.userInfo().username, "dev"]].reduce((t, [from, to]) => t.replaceAll(from, to), t);
const fixedDate = (t) => t.replace(/(Today's date is )\d{4}-\d{2}-\d{2}/g, "$12026-01-01");
const scrub = (blocks) => blocks.map((b) => (b.text === undefined ? b : { ...b, text: fixedDate(clean(b.text)) }));
const out = { version, cwd: neutral, system: scrub(main.system), context: scrub(context), environment: scrub(environment), tools: main.tools };
const text = JSON.stringify(out);
if (/gitStatus|Codebase and user instructions/.test(text)) throw new Error("the capture holds a repository's instructions or git status");
const leaked = text.match(new RegExp(`${os.userInfo().username}|mbx-cache|Felipe`, "i"));
if (leaked) throw new Error(`the capture still holds ${leaked[0]}`);
fs.writeFileSync(path.join(dir, "claude-code.json"), JSON.stringify(out, null, 1));
console.log(`${version}: ${main.tools.length} tools, ${out.system.length} system, ${context.length} context and ${environment.length} environment blocks, cwd ${neutral}`);
fs.rmSync(scratch, { recursive: true, force: true });
