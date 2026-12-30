import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { CheckRow, Status } from '../types'
import {
  checkLine,
  claimLine,
  contextInfo,
  delegateLine,
  effortMap,
  effortRow,
  speedOf,
  effortValue,
  health,
  limitLine,
  parseStatus,
  routing,
  saved,
  stripSvg,
  stuckLine,
  unroutedStatus,
  type Col,
} from './format'

const status = atom({ plugin: 'mmate', key: 'status' } as const, null, { shape: 'status-3' })
// null: not run; 'running': in flight; else one entry per model. Cleared by the next refresh.
const check = atom({ plugin: 'mmate', key: 'check' } as const, null, { shape: 'check-1' })

// Whether the band is folded to one row, kept across sessions. busy: a reload of the models is running.
const collapsed = atom({ plugin: 'mmate', key: 'collapsed' } as const, false)
const settings = atom({ plugin: 'mmate', key: 'settings' } as const, false)
const busy = atom({ plugin: 'mmate', key: 'busy' } as const, false)

// The binary the shim exports, or plain `mmate` where PATH holds it.
const bin = async ($: EngineInterface) => (await $.env.get('MMATE_BIN').catch(() => undefined)) || 'mmate'
const run = async ($: EngineInterface, args: string[], timeoutMs = 10_000) => $.process.run([await bin($), ...args], { timeoutMs })

// The band's data, refreshed on session start, every turn's end and every minute.
// The shim sets MMATE_URL only for sessions that really run through mmate. A session without it either was
// started past mmate on purpose (nothing to say) or is Claude Desktop's own binary after an update replaced the shim.
const refresh = async ($: EngineInterface) => {
  let next: Status | null
  if (await $.env.get('MMATE_URL').catch(() => undefined)) {
    try {
      const ran = await run($, ['status', '--json', '--minutes', '1440', '--session', await $.session.id(), '--model', await $.session.model()])
      next = parseStatus(ran.stdout, ran.stderr)
    } catch (err) {
      next = parseStatus('', String(err))
    }
  } else {
    next = await run($, ['status', '--json']).then(
      ran => unroutedStatus(ran.stdout),
      () => null,
    )
  }
  try {
    const previous = await read($, status)
    const before = previous?.limit
    await update($, status, () => next)
    // Say when more requests went to the stronger model since the last look.
    if (next?.stuck && next.stuck.requests > (previous?.stuck?.requests ?? 0)) $.ui.toast(stuckLine(next.stuck))
    // Say when the session moves to the other model at Claude's usage limit, and when it comes back.
    if (next?.limit && !before) $.ui.toast(limitLine(next.limit))
    // The status also drops the limit on `/model` or `native`: it is over only once its time has passed.
    else if (before && next?.route && !next.limit && before.until * 1000 <= Date.now()) $.ui.toast("Claude's usage limit has reset: back on Claude.")
    // Check results stand until the next refresh of a routed session.
    if (next !== null) await update($, check, () => null)
  } catch {
    // The band keeps what it had.
  }
}

// Reload models: read opencode's models and credentials again (a no-op when it is off), then the status.
const reloadModels = async ($: EngineInterface) => {
  await update($, busy, () => true)
  try {
    const ran = await run($, ['refresh'], 120_000).catch(err => ({ stdout: '', stderr: String(err) }))
    const line = ran.stdout.trim().split(String.fromCharCode(10)).pop()?.trim() ?? ''
    if (line.includes('reloaded') || line.includes('models')) $.ui.toast(line)
    await refresh($)
  } finally {
    await update($, busy, () => false)
  }
}

const LABEL: Record<string, string> = { on: 'on', native: 'native', off: 'off' }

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
    // The claim check answers after the turn has ended, so look once more.
    if ((await read($, status).catch(() => null))?.claimCheck) $.clock.after(5_000, () => void refresh($))
    return next(e)
  }).catch(($, e, next) => next(e))

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const s = await read($, status)
    if (!s || e.props.hasSurvey) return next(e)
    // Other mods share this slot: draw theirs below ours instead of replacing it.
    // next(e) rejects only when nothing answers beneath (the test harness): the band still draws.
    const below = await next(e).catch(() => undefined)
    const { Box, Text, Button } = $.ui.resolve(e)
    // bodyColumns counts terminal cells; a graphical surface draws Buttons wider than their cells, so a row sized to it wraps there.
    const width = e.surface === 'terminal' ? e.props.bodyColumns : undefined
    // The engine's own row may not sit under a sized Box: stack it outside ours, as the band's rows are stacked.
    const stack = (view: ReturnType<typeof Box>) =>
      below ? (
        <Box flexDirection="column">
          {view}
          {below}
        </Box>
      ) : (
        view
      )
    const choice = (key: string, value: string, current: string, onPress: () => unknown) => (
      <Button
        key={key}
        label={LABEL[value] ?? value}
        {...(value === current ? { variant: 'primary' as const } : { plain: true as const, dimColor: true })}
        onPress={onPress}
      />
    )

    if (s.notUsingMmate) {
      const repair = async () => {
        const ran = await run($, ['install', 'desktop'], 120_000).catch(err => ({ exitCode: 1, stdout: '', stderr: String(err) }))
        $.ui.toast(
          ran.exitCode === 0
            ? 'mmate is back in Claude Code: start a new session to use it.'
            : `Repair failed: ${(ran.stderr || ran.stdout).trim().slice(0, 200)}`,
        )
      }
      return stack(
        <Box flexDirection="row" alignItems="center" gap={1} width={width}>
          <Text color="error">This session is not using mmate: Claude Desktop updated Claude Code. Repair it, then start a new session.</Text>
          <Box flexGrow={1} />
          <Button key="repair" label="Repair" variant="primary" onPress={repair} />
        </Box>,
      )
    }

    const folded = await read($, collapsed)
    const working = await read($, busy)
    const settingsOpen = await read($, settings)
    const tested = await read($, check)
    const usage = await $.session.usage().catch(() => undefined)
    // The shim may rewrite the id to the model; routing() keeps that from printing `X → X`.
    const sessionModel = await $.session.model().catch(() => undefined)

    const setMode = async (mode: 'on' | 'native') => {
      await run($, ['mode', mode, '--session', await $.session.id()]).catch(() => {})
      await refresh($)
    }
    // The default for sessions that start later; `off` leaves Claude Code alone at launch.
    const setDefault = async (mode: 'on' | 'native' | 'off') => {
      await run($, ['mode', mode]).catch(() => {})
      await refresh($)
    }
    const setOpencode = async (enable: boolean) => {
      await update($, busy, () => true)
      try {
        const ran = await run($, ['opencode', enable ? 'on' : 'off'], 120_000).catch(err => ({ exitCode: 1, stdout: '', stderr: String(err) }))
        $.ui.toast(
          ran.exitCode === 0
            ? enable
              ? "using opencode's models"
              : "opencode's models off"
            : `opencode ${enable ? 'on' : 'off'} failed: ${(ran.stderr || ran.stdout).trim().slice(0, 200)}`,
        )
        await refresh($)
      } finally {
        await update($, busy, () => false)
      }
    }
    const copyStatus = async () => {
      const ran = await run($, ['status', '--minutes', '1440', '--session', await $.session.id()]).catch(() => undefined)
      const done = await $.ui.copy({ text: ran?.stdout ?? '', surface: e.surface })
      $.ui.toast(done.isCopied ? 'mmate status copied' : `Copy failed: ${done.reason}`)
    }
    const checkModels = async () => {
      await update($, check, () => 'running' as const)
      // Exit code 1 means "not ok" and still prints the JSON.
      let out: CheckRow[]
      try {
        const ran = await run($, ['check', '--json'], 120_000)
        out = (JSON.parse(ran.stdout) as CheckRow[]).map(c => ({ handle: String(c.handle), ok: c.ok === true, status: c.status, ms: c.ms, error: c.error ?? null }))
      } catch (err) {
        out = [{ handle: 'check', ok: false, status: String(err).slice(0, 60), ms: 0 }]
      }
      await update($, check, () => out)
    }
    const diag = health(s)
    const row = effortRow(s.rows)
    const cols: Col[] = [
      { key: 'route', label: 'route', ...routing(s.route, sessionModel) },
      { key: 'effort', label: 'effort', value: effortValue(row), sub: effortMap(s.route) },
      { key: 'speed', label: 'speed', ...speedOf(row) },
      { key: 'price', label: 'Claude list price', ...saved(s) },
      { key: 'context', label: 'context', ...contextInfo(s.route, { window: usage?.context?.window, tokens: usage?.context?.tokens }) },
      { key: 'status', label: 'status', value: diag.value, sub: diag.images, tone: diag.ok ? 'success' : 'error' },
    ]
    const delegates = delegateLine(s.delegates)
    const claim = claimLine(s.claims)
    const toggle = async () => {
      const nowFolded = !folded
      await update($, collapsed, () => nowFolded)
      await $.store.set('collapsed', nowFolded).catch(() => {})
    }
    const reloadButton = <Button key="reload" plain label={working ? 'Reloading...' : 'Reload models'} onPress={() => reloadModels($)} />
    if (folded) {
      // One row: what a glance needs, and the way back.
      const summary = `${cols[0]!.value}  ·  effort ${cols[1]!.value}  ·  ${s.limit ? limitLine(s.limit) : diag.value}`
      return stack(
        <Box flexDirection="row" alignItems="center" gap={1} width={width}>
          <Button key="toggle" plain label="▸ mmate" onPress={toggle} />
          {claim !== '' && <Text color="error">⚑ {s.claims!.length}</Text>}
          <Text color={diag.ok ? undefined : 'error'} dimColor={diag.ok} wrap="truncate-end">
            {summary}
          </Text>
          <Box flexGrow={1} />
          {reloadButton}
        </Box>,
      )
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

    return stack(
      // The desktop's SVG draws its own line at the top, which would touch the buttons without the gap.
      <Box flexDirection="column" width={width} gap={e.surface === 'desktop' ? 1 : 0}>
        <Box flexDirection="row" alignItems="center" gap={1}>
          <Button key="toggle" plain label="▾ mmate" onPress={toggle} />
          {(['on', 'native'] as const).map(m => choice(m, m, s.mode, () => setMode(m)))}
          <Box flexGrow={1} />
          {reloadButton}
          <Button key="settings" plain label={settingsOpen ? '⚙ Settings ▴' : '⚙ Settings'} onPress={() => update($, settings, () => !settingsOpen)} />
        </Box>
        {strip}
        {s.limit && <Text color="warning">{limitLine(s.limit)}</Text>}
        {s.stuck && <Text color="warning">{stuckLine(s.stuck)}</Text>}
        {claim !== '' && (
          <Text color="error" wrap="truncate-end">
            {claim}
          </Text>
        )}
        {settingsOpen && (
          <Box flexDirection="column">
            <Box flexDirection="row" alignItems="center" gap={1}>
              <Text dimColor>Default for new sessions</Text>
              {(['on', 'native', 'off'] as const).map(m => choice(`default-${m}`, m, s.defaultMode ?? 'on', () => setDefault(m)))}
            </Box>
            {s.opencode?.installed && (
              <Box flexDirection="row" alignItems="center" gap={1}>
                <Text dimColor>opencode models</Text>
                {(['on', 'off'] as const).map(v => choice(`opencode-${v}`, v, s.opencode!.enabled ? 'on' : 'off', () => setOpencode(v === 'on')))}
              </Box>
            )}
            <Box flexDirection="row" alignItems="center" gap={1}>
              <Button key="check" plain label={tested === 'running' ? 'Checking...' : 'Check models'} onPress={checkModels} />
              <Button key="copy" plain label="Copy status" onPress={copyStatus} />
            </Box>
          </Box>
        )}
        {(delegates !== '' || Array.isArray(tested)) && (
          <Box flexDirection="column">
            {Array.isArray(tested) &&
              tested.map(c => (
                <Text key={c.handle} color={!c.ok ? 'error' : c.error ? 'warning' : 'success'}>
                  {checkLine(c)}
                </Text>
              ))}
            {delegates !== '' && <Text dimColor>{delegates}</Text>}
          </Box>
        )}
      </Box>,
    )
  }).catch(($, e, next) => next(e))
}
