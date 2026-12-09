import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { CheckRow, Status } from '../types'
import {
  checkLine,
  contextInfo,
  delegateLine,
  effortMap,
  effortRow,
  speedOf,
  effortValue,
  fmtTokens,
  health,
  parseStatus,
  routing,
  saved,
  stripSvg,
  type Col,
} from './format'

const status = atom({ plugin: 'mmate', key: 'status' } as const, null, { shape: 'status-1' })
// null: not run; 'running': in flight; else one entry per model. Cleared by the next refresh.
const check = atom({ plugin: 'mmate', key: 'check' } as const, null, { shape: 'check-1' })

// Whether the band is folded to one row, kept across sessions. busy: a refresh of opencode's models is running.
const collapsed = atom({ plugin: 'mmate', key: 'collapsed' } as const, false)
const settings = atom({ plugin: 'mmate', key: 'settings' } as const, false)
const busy = atom({ plugin: 'mmate', key: 'busy' } as const, false)

// The binary the shim exports, or plain `mmate` where PATH holds it.
const bin = async ($: EngineInterface) => (await $.env.get('MMATE_BIN')) || 'mmate'
const run = async ($: EngineInterface, args: string[], timeoutMs = 10_000) => $.process.run([await bin($), ...args], { timeoutMs })

// The band's data, refreshed on session start, every turn's end and every minute.
// The shim sets MMATE_URL only for sessions that really run through mmate.
const refresh = async ($: EngineInterface) => {
  let next: Status | null = null
  if (await $.env.get('MMATE_URL').catch(() => undefined)) {
    try {
      const ran = await run($, [
        'status',
        '--json',
        '--minutes',
        '1440',
        '--session',
        await $.session.id(),
        '--model',
        await $.session.model(),
      ])
      next = parseStatus(ran.stdout, ran.stderr)
    } catch (err) {
      next = parseStatus('', String(err))
    }
  }
  try {
    await update($, status, () => next)
    // Test results stand until the next refresh of a routed session.
    if (next !== null) await update($, check, () => null)
  } catch {
    // The band keeps what it had.
  }
}

// Refresh button: read opencode's models and credentials again (a no-op when it is not enabled), then the status.
const refreshAll = async ($: EngineInterface) => {
  await update($, busy, () => true)
  try {
    const ran = await run($, ['refresh'], 120_000).catch(err => ({ stdout: '', stderr: String(err) }))
    const line = ran.stdout.trim().split(String.fromCharCode(10)).pop()?.trim() ?? ''
    if (line.includes('refreshed') || line.includes('updated')) $.ui.toast(line)
    await refresh($)
  } finally {
    await update($, busy, () => false)
  }
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const saved = await $.store.get('collapsed').catch(() => undefined)
    if (saved === true) await update($, collapsed, () => true).catch(() => {})
    void refresh($)
    $.clock.every(60_000, () => void refresh($))
    return next(e)
  }).catch(($, e, next) => next(e))

  on('turn.complete', async ($, e, next) => {
    void refresh($)
    return next(e)
  }).catch(($, e, next) => next(e))

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const s = await read($, status)
    if (!s || e.props.hasSurvey) return next(e)
    // Other mods share this slot: draw theirs below ours instead of replacing it.
    // next(e) rejects only when nothing answers beneath (the test harness): the band still draws.
    const below = await next(e).catch(() => undefined)
    const folded = await read($, collapsed)
    const working = await read($, busy)
    const settingsOpen = await read($, settings)

    const tested = await read($, check)
    const usage = await $.session.usage().catch(() => undefined)
    // The shim may rewrite the id to the handle; routing() keeps that from printing `X → X`.
    const sessionModel = await $.session.model().catch(() => undefined)
    const { Box, Text, Button } = $.ui.resolve(e)
    // bodyColumns counts terminal cells; a graphical surface draws Buttons wider than their cells, so a row sized to it wraps there.
    const width = e.surface === 'terminal' ? e.props.bodyColumns : undefined

    const setMode = async (mode: 'models' | 'claude') => {
      await run($, ['mode', mode, '--session', await $.session.id()]).catch(() => {})
      await refresh($)
    }
    // The default for sessions that start later; `off` leaves Claude Code alone at launch.
    const setDefault = async (mode: 'models' | 'claude' | 'off') => {
      await run($, ['mode', mode]).catch(() => {})
      await refresh($)
    }
    const setOpencode = async (enable: boolean) => {
      await update($, busy, () => true)
      try {
        await run($, ['opencode', enable ? 'on' : 'off'], 120_000).catch(() => {})
        $.ui.toast(enable ? "using opencode's models" : "opencode's models off")
        await refresh($)
      } finally {
        await update($, busy, () => false)
      }
    }
    const copyId = async () => {
      const done = await $.ui.copy({ text: await $.session.id(), surface: e.surface })
      $.ui.toast(done.isCopied ? 'session id copied' : `Copy failed: ${done.reason}`)
    }
    const copyStatus = async () => {
      const ran = await run($, ['status', '--minutes', '1440', '--session', await $.session.id()]).catch(() => undefined)
      const done = await $.ui.copy({ text: ran?.stdout ?? '', surface: e.surface })
      $.ui.toast(done.isCopied ? 'mmate status copied' : `Copy failed: ${done.reason}`)
    }
    const test = async () => {
      await update($, check, () => 'running' as const)
      // Exit code 1 means "not ok" and still prints the JSON.
      let out: CheckRow[]
      try {
        const ran = await run($, ['check', '--json'], 30_000)
        out = (JSON.parse(ran.stdout) as CheckRow[]).map(c => ({ handle: String(c.handle), ok: c.ok === true, status: c.status, ms: c.ms }))
      } catch (err) {
        out = [{ handle: 'check', ok: false, status: String(err).slice(0, 60), ms: 0 }]
      }
      await update($, check, () => out)
    }
    const diag = health(s)
    const sv = saved(s)
    const row = effortRow(s.rows)
    const cols: Col[] = [
      { key: 'routing', label: 'routing', ...routing(s.route, sessionModel) },
      { key: 'effort', label: 'effort', value: effortValue(row), sub: effortMap(s.route) },
      { key: 'speed', label: 'speed', ...speedOf(row) },
      { key: 'saved', label: 'saved', value: s.savedUsd ? `≈ $${s.savedUsd.toFixed(2)}` : fmtTokens(sv.tokens), sub: `${fmtTokens(sv.tokens)} tok · ${sv.requests} req · ${sv.share}% off Claude` },
      { key: 'context', label: 'context', ...contextInfo(s.route, { window: usage?.context?.window, tokens: usage?.context?.tokens }) },
      { key: 'health', label: 'health', value: diag.value, sub: diag.images, tone: diag.ok ? 'success' : 'error' },
    ]
    const delegates = delegateLine(s.delegates)
    const toggle = async () => {
      const nowFolded = !folded
      await update($, collapsed, () => nowFolded)
      await $.store.set('collapsed', nowFolded).catch(() => {})
    }
    const refreshButton = (
      <Button key="refresh" plain label={working ? 'Refreshing...' : 'Refresh'} onPress={() => refreshAll($)} />
    )
    if (folded) {
      // One row: what a glance needs, and the way back.
      const summary = `${cols[0]!.value}  ·  effort ${cols[1]!.value}  ·  ${diag.value}`
      const compact = (
        <Box flexDirection="row" alignItems="center" gap={1} width={width}>
          <Button key="toggle" plain label="▸ mmate" onPress={toggle} />
          <Text color={diag.ok ? undefined : 'error'} dimColor={diag.ok} wrap="truncate-end">
            {summary}
          </Text>
          <Box flexGrow={1} />
          {refreshButton}
        </Box>
      )
      return below ? (
        <Box flexDirection="column">
          {compact}
          {below}
        </Box>
      ) : compact
    }

    let strip = (
      <Box flexDirection="row" gap={2}>
        {cols.map(c => (
          // Off the terminal the columns share the row; a width in cells would leave most of it empty and cut the text.
          <Box key={c.key} flexDirection="column" {...(width === undefined ? { flexGrow: 1 } : { width: Math.max(10, Math.floor(width / cols.length) - 2) })}>
            <Text dimColor>{c.label}</Text>
            <Text bold color={c.tone} wrap="truncate-end">
              {c.value}
            </Text>
            <Text dimColor wrap="truncate-end">
              {c.sub}
            </Text>
          </Box>
        ))}
      </Box>
    )
    // Text glyphs make broken lines in the desktop's proportional font; an SVG draws real ones.
    if (e.surface === 'desktop') {
      const { Svg } = $.ui.resolve(e)
      strip = <Svg source={stripSvg(cols)} alt={cols.map(c => `${c.label} ${c.value}`.trim()).join(', ')} />
    }

    // The engine's own row may not sit under a sized Box: stack it outside ours, as the band's rows are stacked.
    const view = (
      // The desktop's SVG draws its own line at the top, which would touch the buttons without the gap.
      <Box flexDirection="column" width={width} gap={e.surface === 'desktop' ? 1 : 0}>
        <Box flexDirection="row" alignItems="center" gap={1}>
          <Button key="toggle" plain label="▾ mmate" onPress={toggle} />
          {(['models', 'claude'] as const).map(m => (
            <Button
              key={m}
              label={m}
              {...(m === s.mode ? { variant: 'primary' as const } : { plain: true as const, dimColor: true })}
              onPress={() => setMode(m)}
            />
          ))}
          <Box flexGrow={1} />
          <Button key="settings" plain label={settingsOpen ? '⚙ Settings ▴' : '⚙ Settings'} onPress={() => update($, settings, () => !settingsOpen)} />
          <Button key="id" plain label="Copy session ID" onPress={copyId} />
          <Button key="test" plain label={tested === 'running' ? 'Testing...' : 'Test models'} onPress={test} />
          <Button key="copy" plain label="Copy status" onPress={copyStatus} />
          {refreshButton}
        </Box>
        {strip}
        {settingsOpen && (
          <Box flexDirection="column">
            <Box flexDirection="row" alignItems="center" gap={1}>
              <Text dimColor>New sessions</Text>
              {(['models', 'claude', 'off'] as const).map(m => (
                <Button
                  key={`default-${m}`}
                  label={m}
                  {...(m === (s.defaultMode ?? 'models') ? { variant: 'primary' as const } : { plain: true as const, dimColor: true })}
                  onPress={() => setDefault(m)}
                />
              ))}
              <Text dimColor>(this session: the buttons above)</Text>
            </Box>
            {s.opencode?.installed && (
              <Box flexDirection="row" alignItems="center" gap={1}>
                <Text dimColor>opencode's models and credentials</Text>
                <Button
                  key="opencode"
                  label={s.opencode.enabled ? 'On: turn off' : 'Off: turn on'}
                  {...(s.opencode.enabled ? { plain: true as const } : { variant: 'primary' as const })}
                  onPress={() => setOpencode(!s.opencode!.enabled)}
                />
              </Box>
            )}
          </Box>
        )}
        {(delegates !== '' || Array.isArray(tested)) && (
          <Box flexDirection="column">
            {Array.isArray(tested) &&
              tested.map(c => (
                <Text key={c.handle} color={c.ok ? 'success' : 'error'}>
                  {checkLine(c)}
                </Text>
              ))}
            {delegates !== '' && <Text dimColor>{delegates}</Text>}
          </Box>
        )}
      </Box>
    )
    return below ? (
      <Box flexDirection="column">
        {view}
        {below}
      </Box>
    ) : view
  }).catch(($, e, next) => next(e))
}