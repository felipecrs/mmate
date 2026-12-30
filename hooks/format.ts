// Pure helpers for the band: no `$`, so the tests call them directly.

import type { CheckRow, Route, Row, Status } from '../types'

const n = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0)

export const fmtTokens = (t: number): string => {
  const short = (v: number, unit: string) => `${(v / (unit === 'M' ? 1e6 : 1e3)).toFixed(1).replace(/\.0$/, '')}${unit}`
  return t >= 1e6 ? short(t, 'M') : t >= 1e3 ? short(t, 'k') : String(Math.round(t))
}

// `mmate status --json`, defensively: a missing field reads as an empty one,
// a run that answers nothing still draws with its reason as the one problem.
export function parseStatus(stdout: string, stderr = ''): Status {
  const failed = (text: string): Status => ({
    ok: false,
    mode: 'on',
    windowMinutes: 0,
    problems: [`mmate status failed: ${text.trim().slice(0, 120)}`],
    rows: [],
  })
  let s: Record<string, unknown>
  try {
    s = JSON.parse(stdout) as Record<string, unknown>
  } catch {
    return failed(stderr || stdout || 'no output')
  }
  return {
    ok: s.ok === true,
    mode: s.mode === 'native' || s.mode === 'off' ? s.mode : 'on',
    defaultMode: s.defaultMode === 'native' || s.defaultMode === 'off' ? s.defaultMode : 'on',
    launchMode: s.launchMode === 'native' || s.launchMode === 'off' ? s.launchMode : 'on',
    bypass: s.bypass === true,
    unrouted: Array.isArray(s.unrouted) ? s.unrouted.map(p => String(p)) : [],
    opencode:
      s.opencode && typeof s.opencode === 'object'
        ? { enabled: s.opencode.enabled === true, installed: s.opencode.installed === true }
        : undefined,
    windowMinutes: n(s.windowMinutes),
    limit: s.limit && typeof s.limit === 'object' ? (s.limit as Status['limit']) : null,
    stuck: s.stuck && typeof s.stuck === 'object' ? (s.stuck as Status['stuck']) : null,
    problems: Array.isArray(s.problems) ? s.problems.map(p => String(p)) : [],
    route: (s.route ?? null) as Route | null,
    delegates: (s.delegates ?? {}) as Status['delegates'],
    totals: (s.totals ?? {}) as Status['totals'],
    savedUsd: typeof s.savedUsd === 'number' && Number.isFinite(s.savedUsd) ? s.savedUsd : undefined,
    claimCheck: s.claimCheck === true,
    claims: Array.isArray(s.claims) ? s.claims.map(c => ({ claim: String(c?.claim ?? ''), why: String(c?.why ?? '') })) : [],
    rows: Array.isArray(s.rows) ? (s.rows as Row[]) : [],
  }
}

// A session the shim did not start (no MMATE_URL): the band warns only when Claude Desktop has binaries without
// mmate and this environment does not skip mmate on purpose (MMATE_BYPASS, MMATE_MODE=off, route off).
// null when there is nothing to warn about, or mmate did not answer.
export function unroutedStatus(stdout: string): Status | null {
  try {
    JSON.parse(stdout)
  } catch {
    return null
  }
  const s = parseStatus(stdout)
  return s.unrouted?.length && !s.bypass && s.launchMode !== 'off' ? { ...s, notUsingMmate: true } : null
}

// Claude's plan limit moved the session: which model answers, and when Claude is tried again (local time).
export const limitLine = (limit: { model: string; until: number }): string =>
  `Claude's usage limit is reached: ${limit.model} answers until ${new Date(n(limit.until) * 1000).toLocaleString(undefined, { weekday: 'short', hour: '2-digit', minute: '2-digit' })}`

// A command kept failing and `harnesses.claude.stuck` sent requests to a stronger model.
export const stuckLine = (stuck: { model: string; requests: number }): string =>
  `A command kept failing. Requests sent to ${stuck.model}: ${n(stuck.requests)}`

// The main loop's row: the newest one that says an effort level.
export const effortRow = (rows: Row[]): Row | undefined => {
  const withEffort = rows.filter(r => r.effort != null)
  const pool = withEffort.length > 0 ? withEffort : rows
  return [...pool].sort((a, b) => n(a.lastAgoSec) - n(b.lastAgoSec))[0]
}

// How fast the main loop's model answers: tokens per second while it writes, and the wait for the first one.
export function speedOf(r: Row | undefined): { value: string; sub: string } {
  const tps = r?.tokensPerSec
  const ttfb = r?.ttfbMs
  return {
    value: tps != null ? `${Math.round(tps)} tok/s` : '-',
    sub: ttfb != null ? `first token ${(ttfb / 1000).toFixed(1)}s` : '',
  }
}

// `max → high`: what the session asked and what the provider received.
export const effortValue = (r: Row | undefined): string => {
  if (r?.effort == null) return '-'
  const up = r.upstreamEffort
  return up != null && up !== r.effort ? `${r.effort} → ${up}` : r.effort
}

// The level map on one dim line, identity pairs left out (they say nothing); a model with no
// map takes the names as they are.
export function effortMap(route: Route | null | undefined): string {
  const map = route?.effort
  if (map == null || typeof map !== 'object') return 'passes through'
  const parts = (['low', 'medium', 'high', 'xhigh', 'max'] as const)
    .filter(level => map[level] != null && map[level] !== level)
    .map(level => `${level}→${map[level]}`)
  return parts.length > 0 ? parts.join(' ') : 'passes through'
}

export function routing(route: Route | null | undefined, sessionModel?: string): { value: string; sub: string } {
  if (!route || !route.model) return { value: '-', sub: '' }
  if (route.via !== 'mmate') return { value: `${route.model} → Claude`, sub: 'not routed' }
  // An id that already is the handle shows once: `LARGE-1 → LARGE-1` says nothing.
  const one = route.model === route.handle || sessionModel === route.handle
  const value = one ? (route.handle ?? '?') : `${route.model} → ${route.handle ?? '?'}`
  // The provider next to the model, so two models of one name stay apart.
  return { value, sub: [route.upstreamModel ?? route.name, route.provider].filter(Boolean).join(' · ') }
}

// What did not go to Claude: priced at Claude's list price when the router knows it (an upper bound), else in tokens.
export function saved(s: Status): { value: string; sub: string } {
  const other = s.totals?.other
  const requests = n(other?.requests)
  const tokens = n(other?.inputTokens) + n(other?.outputTokens)
  const all = requests + n(s.totals?.claude?.requests)
  const share = all === 0 ? 0 : Math.round((requests / all) * 100)
  return {
    value: s.savedUsd ? `$${s.savedUsd.toFixed(2)} avoided` : `${fmtTokens(tokens)} tok`,
    sub: `${share}% not on Claude`,
  }
}

export function contextInfo(
  route: Route | null | undefined,
  usage: { window?: number; tokens?: number },
): { value: string; sub: string } {
  const window = route?.context ?? usage.window
  if (!window) return { value: '-', sub: '' }
  if (usage.tokens == null) return { value: fmtTokens(window), sub: '' }
  return { value: fmtTokens(window), sub: `${fmtTokens(usage.tokens)} used · ${Math.min(999, Math.round((usage.tokens / window) * 100))}%` }
}

export function health(s: Status): { ok: boolean; value: string; images: string } {
  const ok = s.ok && s.problems.length === 0
  const images =
    s.route != null && s.route.via === 'mmate' && s.route.vision === false && s.route.imageModel ? `images → ${s.route.imageModel}` : ''
  // A model failing right now says more than "not ok": the newest failed row's error.
  const failed = s.rows.filter(r => r.lastOk === false && r.lastError).sort((a, b) => n(a.lastAgoSec) - n(b.lastAgoSec))[0]
  const problem = s.problems[0] ?? (failed ? `${failed.handle ?? failed.model}: ${failed.lastError}` : undefined)
  return { ok: ok && !problem, value: problem ?? (ok ? 'ok' : 'not ok'), images }
}

// `haiku → FLASH-2 · sonnet → LARGE-1 · opus → Claude · fable → Claude`
export function delegateLine(delegates: Status['delegates']): string {
  return (['haiku', 'sonnet', 'opus', 'fable'] as const)
    .filter(name => delegates?.[name] != null)
    .map(name => {
      const d = delegates?.[name]
      return `${name} → ${d != null && d.via === 'mmate' && d.handle ? d.handle : 'Claude'}`
    })
    .join(' · ')
}

// The newest flagged claim of the session on one line, with how many there are. Empty with none.
export function claimLine(claims: Status['claims']): string {
  const newest = claims?.at(-1)
  if (!newest) return ''
  const count = claims!.length === 1 ? 'Unbacked claim' : `${claims!.length} unbacked claims, the last one`
  return `⚑ ${count}: "${newest.claim}" (${newest.why})`
}

// `ok` with an `error` is a throttled model (429 or 402): reachable, so not a failure.
export const checkLine = (c: CheckRow): string =>
  !c.ok ? `${c.handle} FAIL ${c.error || String(c.status)}` : c.error ? `${c.handle} throttled: ${c.error}` : `${c.handle} ok ${c.ms}ms`

export type Col = { key: string; label: string; value: string; sub: string; tone?: 'success' | 'error' }

const esc = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
const fit = (s: string, max: number) => (s.length > max ? `${s.slice(0, Math.max(1, max - 1))}…` : s)

const FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', system-ui, sans-serif"
// The image cannot read the app's theme, so it follows the system's.
// shortcut: an app theme that differs from the system theme gets the wrong text color; pass the theme in if that bites.
const STYLE = `.l{fill:#87867f;font:11px ${FONT}}.s{fill:#87867f;font:10px ${FONT}}.v{fill:#1f1e1d;font:600 15px ${FONT}}.d{stroke:#1f1e1d;stroke-opacity:.12}.success{fill:#2e7d32}.error{fill:#c62828}@media (prefers-color-scheme:dark){.v{fill:#ecebe6}.d{stroke:#fff;stroke-opacity:.14}.success{fill:#6abf69}.error{fill:#ef6a5a}}`

// One width per column (route, effort, speed, price, context, status), each sized to its usual longest text as
// Chrome draws it in Segoe UI: `sonnet → custom/big` 150px, the effort map `medium→high high→medium xhigh→max` 193px.
// The desktop scales the image down to a narrower slot, so the columns keep their proportions at any width.
export const WIDTHS = [165, 205, 100, 120, 90, 122]
// Pixels per character, measured as above with a little slack: 15px semibold values, 10px sub lines.
const VALUE_PX = 7.6
const SUB_PX = 5.5

// The strip as one SVG for surfaces that draw it: real 1px dividers and exact columns.
export function stripSvg(cols: Col[]): string {
  const height = 62
  const width = WIDTHS.reduce((a, b) => a + b, 0)
  let x = 0
  let body = `<line class="d" x1="0" y1="0.5" x2="${width}" y2="0.5"/>`
  cols.forEach((c, i) => {
    const w = WIDTHS[i] ?? 0
    const left = x + (i === 0 ? 0 : 12)
    if (i > 0) body += `<line class="d" x1="${x}" y1="12" x2="${x}" y2="${height - 2}"/>`
    body += `<text class="l" x="${left}" y="18">${esc(c.label)}</text>`
    // The system font runs wider than its size suggests; without the slack a column's text meets its neighbour's.
    body += `<text class="v${c.tone ? ` ${c.tone}` : ''}" x="${left}" y="38">${esc(fit(c.value, Math.floor((w - 12) / VALUE_PX)))}</text>`
    if (c.sub) body += `<text class="s" x="${left}" y="55">${esc(fit(c.sub, Math.floor((w - 12) / SUB_PX)))}</text>`
    x += w
  })
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}"><style>${STYLE}</style>${body}</svg>`
}