// Records what the Claude Code on the PATH sends to the API: its system prompt and its built-in tools.
// A stub server answers "ok"; no model is involved. Writes target/bench/toolcalls/claude-code.json
// (not committed: it holds Anthropic's text). Run it with `node bench/toolcalls/capture.mjs`.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { spawn, execFileSync } from "node:child_process";

const root = path.resolve(import.meta.dirname, "../..");
const dir = path.join(root, "target/bench/toolcalls");
const cwd = path.join(dir, "app");
fs.mkdirSync(cwd, { recursive: true });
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
fs.writeFileSync(path.join(dir, "claude-code.json"), JSON.stringify({ version, cwd, system: main.system, tools: main.tools }, null, 1));
console.log(`${version}: ${main.tools.length} tools (${main.tools.map((t) => t.name).join(", ")}), cwd ${cwd}`);
