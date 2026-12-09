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
    mode: 'models',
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
    mode: s.mode === 'claude' ? 'claude' : 'models',
    defaultMode: s.defaultMode === 'claude' || s.defaultMode === 'off' ? s.defaultMode : 'models',
    opencode:
      s.opencode && typeof s.opencode === 'object'
        ? { enabled: s.opencode.enabled === true, installed: s.opencode.installed === true }
        : undefined,
    windowMinutes: n(s.windowMinutes),
    problems: Array.isArray(s.problems) ? s.problems.map(p => String(p)) : [],
    route: (s.route ?? null) as Route | null,
    delegates: (s.delegates ?? {}) as Status['delegates'],
    totals: (s.totals ?? {}) as Status['totals'],
    savedUsd: typeof s.savedUsd === 'number' && Number.isFinite(s.savedUsd) ? s.savedUsd : undefined,
    rows: Array.isArray(s.rows) ? (s.rows as Row[]) : [],
  }
}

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

export function saved(s: Status): { tokens: number; requests: number; share: number } {
  const other = s.totals?.other
  const requests = n(other?.requests)
  const tokens = n(other?.inputTokens) + n(other?.outputTokens)
  const all = requests + n(s.totals?.claude?.requests)
  return { tokens, requests, share: all === 0 ? 0 : Math.round((requests / all) * 100) }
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
  return { ok, value: ok ? 'ok' : (s.problems[0] ?? 'not ok'), images }
}

// `haiku → FLASH-2 · sonnet → LARGE-1 · opus → Claude`
export function delegateLine(delegates: Status['delegates']): string {
  return (['haiku', 'sonnet', 'opus'] as const)
    .filter(name => delegates?.[name] != null)
    .map(name => {
      const d = delegates?.[name]
      return `${name} → ${d != null && d.via === 'mmate' && d.handle ? d.handle : 'Claude'}`
    })
    .join(' · ')
}

export const checkLine = (c: CheckRow): string => (c.ok ? `${c.handle} ok ${c.ms}ms` : `${c.handle} FAIL ${String(c.status)}`)

export type Col = { key: string; label: string; value: string; sub: string; tone?: 'success' | 'error' }

const esc = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
const fit = (s: string, max: number) => (s.length > max ? `${s.slice(0, Math.max(1, max - 1))}…` : s)

const FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', system-ui, sans-serif"
// The image cannot read the app's theme, so it follows the system's.
// shortcut: an app theme that differs from the system theme gets the wrong text color; pass the theme in if that bites.
const STYLE = `.l{fill:#87867f;font:11px ${FONT}}.s{fill:#87867f;font:10px ${FONT}}.v{fill:#1f1e1d;font:600 15px ${FONT}}.d{stroke:#1f1e1d;stroke-opacity:.12}.success{fill:#2e7d32}.error{fill:#c62828}@media (prefers-color-scheme:dark){.v{fill:#ecebe6}.d{stroke:#fff;stroke-opacity:.14}.success{fill:#6abf69}.error{fill:#ef6a5a}}`

// Column widths for five columns over 720px, sized so the longest ordinary line fits: the effort map is the widest.
const WIDTHS = [125, 260, 135, 90, 110]

// The strip as one SVG for surfaces that draw it: real 1px dividers and exact columns.
export function stripSvg(cols: Col[], width = 720): string {
  const height = 62
  const widths = WIDTHS.slice(0, cols.length).map(w => (w * width) / WIDTHS.slice(0, cols.length).reduce((a, b) => a + b, 0))
  let x = 0
  let body = `<line class="d" x1="0" y1="0.5" x2="${width}" y2="0.5"/>`
  cols.forEach((c, i) => {
    const w = widths[i] ?? 0
    const left = x + (i === 0 ? 0 : 12)
    if (i > 0) body += `<line class="d" x1="${x}" y1="12" x2="${x}" y2="${height - 2}"/>`
    body += `<text class="l" x="${left}" y="18">${esc(c.label)}</text>`
    // The system font runs wider than its size suggests; without the slack a column's text meets its neighbour's.
    body += `<text class="v${c.tone ? ` ${c.tone}` : ''}" x="${left}" y="38">${esc(fit(c.value, Math.floor((w - 12) / 8.5)))}</text>`
    if (c.sub) body += `<text class="s" x="${left}" y="55">${esc(fit(c.sub, Math.floor((w - 12) / 6)))}</text>`
    x += w
  })
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}"><style>${STYLE}</style>${body}</svg>`
}