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

// A claim of a reply that nothing it ran backs (`claimCheck`).
export type Claim = { claim: string; why: string }

export type Status = {
  ok: boolean
  mode: 'mmate' | 'claude' | 'off'
  defaultMode?: 'mmate' | 'claude' | 'off'
  // The route a session started in this environment would take, after MMATE_MODE and MMATE_BYPASS.
  launchMode?: 'mmate' | 'claude' | 'off'
  // MMATE_BYPASS or MMATE_MODE=off is set: mmate is skipped on purpose.
  bypass?: boolean
  // Claude Desktop's Claude Code binaries that run without mmate (Desktop updated Claude Code and replaced the shim).
  unrouted?: string[]
  // Set by the band, not mmate: this session has no router (no MMATE_URL).
  notUsingMmate?: boolean
  opencode?: { enabled: boolean; installed: boolean }
  windowMinutes: number
  // Claude's plan limit is reached: the model answering in Claude's place, and until when (Unix seconds).
  limit?: { model: string; until: number } | null
  // A command kept failing (harnesses.claude.stuck): the requests sent to the stronger model, and the last one's model.
  stuck?: { model: string; requests: number } | null
  problems: string[]
  route?: Route | null
  delegates?: { haiku?: Route; sonnet?: Route; opus?: Route; fable?: Route }
  totals?: { claude?: Totals; other?: Totals }
  savedUsd?: number
  // `claimCheck` is on, and this session's flagged claims, oldest first.
  claimCheck?: boolean
  claims?: Claim[]
  rows: Row[]
}

export type CheckRow = { handle: string; provider?: string | null; ok: boolean; status: string | number; ms: number; error?: string | null }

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