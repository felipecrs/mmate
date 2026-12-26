# ADR 0001: One shared router, started on demand

Status: accepted (2026-12-08).

## Context

Every tool a user runs needs a router to talk to, and several run at once: a Claude Desktop session,
a Codex session, VS Code. A router per tool would mean a port per tool, a copy of the models and keys
in each, and one more thing to start by hand. A router that is always running needs an installer,
a service manager on each OS, and something to stop it.

## Decision

The first shim, `mmate attach` or `mmate start` that finds no router starts one (`serve --on-demand`),
detached, on the fixed port 8789. Later ones reuse it. Each session holds one registration
connection (`/__register`), and the router exits ten seconds after the last one closes. A session
that crashes unregisters itself, because the kernel closes its socket.

A new `mmate` on disk takes over without a restart: the running router notices it, starts it with the
listening socket handed over, and exits once the successor answers. Two routers racing to start
resolve the same way: the loser finds the port taken and exits 0 quietly.

A router older than the mmate that finds it is refused, not used: it can silently drop what the newer one counts on
(0.14.0, started from the path `install` had recorded before an upgrade, forwarded only the new messages of a Claude
Code thread: 86 input tokens where the request before had 57,799). It is not stopped for the user: an on-demand
router exits ten seconds after its last session, so one still up is likely serving someone, whose requests would be cut.
The refusal comes only after the fifteen seconds a launcher waits for any router, since a router upgraded a moment ago is handing over to a successor, which it gives as long. A recorded
program that reports an older version is passed over, and `mmate doctor` says so. A build from source
(`0.0.0-development`) never counts as older.

## Evidence

- A fixed port makes "is one running" a connect, not a lookup in a state file that can go stale.
- Windows: a router started from a shim inherited the shim's output handles, so `mmate up` waited
  for it to exit (a 30 second hang). `process::keep_std_handles_private` fixes that, and a test
  covers it.
- The handover test replaces the binary under a running router and sends requests through the swap.

## Consequences

- One port, so two users on one machine need different `listen` ports.
- The router runs with the user's rights, and so does anything that can reach `127.0.0.1:8789`
  ([SECURITY.md](../../SECURITY.md)).
