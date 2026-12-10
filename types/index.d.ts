export type EffortLevel = 'low' | 'medium' | 'high' | 'xhigh' | 'max'

export type Route = {
  model: string
  via: 'mmate' | 'claude'
  handle?: string | null
  name?: string | null
  upstreamModel?: string | null
  provider?: string | null
  vision?: boolean | null
  imageModel?: string | null
  effort?: Partial<Record<EffortLevel, string>> | null
  context?: number | null
  maxOutput?: number | null
}

export type Row = {
  target: string
  model: string
  handle?: string | null
  upstreamModel?: string | null
  requests: number
  failed: number
  p50Ms: number
  ttfbMs?: number | null
  tokensPerSec?: number | null
  lastAgoSec?: number | null
  lastOk?: boolean | null
  lastError?: string | null
  effort?: string | null
  upstreamEffort?: string | null
  inputTokens?: number
  outputTokens?: number
}

export type Totals = { requests: number; inputTokens: number; outputTokens: number }

export type Status = {
  ok: boolean
  mode: 'mmate' | 'claude'
  defaultMode?: 'mmate' | 'claude' | 'off'
  // Set by the band, not mmate: this session runs without the router although mmate is not off.
  unrouted?: boolean
  opencode?: { enabled: boolean; installed: boolean }
  windowMinutes: number
  problems: string[]
  route?: Route | null
  delegates?: { haiku?: Route; sonnet?: Route; opus?: Route }
  totals?: { claude?: Totals; other?: Totals }
  savedUsd?: number
  rows: Row[]
}

export type CheckRow = { handle: string; provider?: string | null; ok: boolean; status: string | number; ms: number }

declare module 'claude-code' {
  interface PluginState {
    mmate: {
      status: Shaped<Status | null>
      check: Shaped<'running' | CheckRow[] | null>
      collapsed: boolean
      settings: boolean
      busy: boolean
    }
  }
}