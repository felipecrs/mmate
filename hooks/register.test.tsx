import { expect, test } from 'claude-code/testing'

import { effortMap, parseStatus } from './format'

const CHECK = JSON.stringify([
  { handle: 'LARGE-1', provider: 't.ai', ok: true, status: 200, ms: 661 },
  { handle: 'FLASH-2', provider: 't.ai', ok: false, status: 429, ms: 90 },
])

// The full contract, with the fields a parallel session adds: effort map, context, maxOutput.
const status = (extra: Record<string, unknown> = {}) =>
  JSON.stringify({
    ok: true,
    mode: 'models',
    windowMinutes: 1440,
    problems: [],
    route: {
      model: 'sonnet',
      via: 'modmate',
      handle: 'LARGE-1',
      name: 'GLM 5.3',
      upstreamModel: 'z-ai/glm-5.3',
      provider: 't.ai',
      vision: false,
      imageModel: 'FLASH-2',
      effort: { low: 'low', medium: 'high', high: 'medium', xhigh: 'max', max: 'max' },
      context: 200000,
      maxOutput: 32768,
    },
    delegates: {
      haiku: { model: 'haiku', via: 'modmate', handle: 'FLASH-2', vision: true },
      sonnet: { model: 'sonnet', via: 'modmate', handle: 'LARGE-1', vision: false, imageModel: 'FLASH-2' },
      opus: { model: 'opus', via: 'claude' },
    },
    totals: {
      claude: { requests: 59, inputTokens: 100000, outputTokens: 20000 },
      other: { requests: 41, inputTokens: 2000000, outputTokens: 300000 },
    },
    rows: [
      {
        target: 'gw',
        model: 'modmate-sonnet',
        handle: 'LARGE-1',
        upstreamModel: 'z-ai/glm-5.3',
        requests: 12,
        failed: 1,
        p50Ms: 2400,
        lastAgoSec: 30,
        lastOk: true,
        lastError: null,
        effort: 'max',
        upstreamEffort: 'high',
        inputTokens: 5000,
        outputTokens: 800,
      },
      {
        target: 'gw',
        model: 'modmate-haiku',
        handle: 'FLASH-2',
        requests: 9,
        failed: 0,
        p50Ms: 500,
        lastAgoSec: 400,
        lastOk: true,
        effort: 'low',
        upstreamEffort: 'low',
        inputTokens: 100,
        outputTokens: 20,
      },
    ],
    ...extra,
  })

// A status from a modmate older than the parallel session: no effort map, no context.
const bare = status({
  route: { model: 'sonnet', via: 'modmate', handle: 'LARGE-1', upstreamModel: 'z-ai/glm-5.3' },
  rows: [{ target: 'gw', model: 'modmate-sonnet', handle: 'LARGE-1', requests: 3, failed: 0, p50Ms: 900, lastOk: true }],
})

// Everything the band reads from `$`, answered as the engine would; `ran` records every process.run.
const start = async ($: any, on: any, out: string, url: string | null = 'http://x', ran: string[][] = []) => {
  on('session.start', (_: any, e: any) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: 'sid' }))
  on('session.model', () => ({ value: 'claude-sonnet-5-5' }))
  on('env.get', (_: any, e: any) => ({ value: e.name === 'MODMATE_BIN' ? '/bin/modmate' : (url ?? undefined) }))
  on('process.run', (_: any, e: any) => {
    ran.push(e.argv as string[])
    return { value: { exitCode: 0, stdout: (e.argv as string[]).includes('check') ? CHECK : out, stderr: '' } }
  })
  on('session.usage', () => ({
    value: { startedAt: 0, context: { window: 200000, tokens: 52000, percent: 26 }, rateLimits: [] },
  }))
  const copied: string[] = []
  on('ui.copy', (_: any, e: any) => {
    copied.push(e.text)
    return { value: { isCopied: true } }
  })
  const toasts: string[] = []
  on('ui.toast', (_: any, e: any) => {
    toasts.push(e.text)
    return { value: undefined }
  })
  await $.session.start({ cwd: '/', surface: 'desktop', isInteractive: true })
  // The session.start hook starts the first refresh without waiting for it; every call
  // it makes settles in microtasks, so a run of ticks is enough without a timer.
  for (let i = 0; i < 20; i++) await Promise.resolve()
  return { ran, copied, toasts }
}

const mount = ($: any, surface: 'desktop' | 'vscode' | 'terminal' = 'desktop') =>
  $.ui.mount({ plugin: 'modmate', component: 'AbovePrompt', surface, props: { hasSurvey: false, bodyColumns: 80 } })

const all = async (ui: any) =>
  (await ui.findAll({ type: 'Text' })).map((t: any) => t.text).join('|')

test('parseStatus: a bad run keeps its reason, a missing field reads as empty', () => {
  const bad = parseStatus('nonsense', 'boom')
  expect(bad.problems[0]).toContain('boom')
  expect(bad.rows).toEqual([])
  const s = parseStatus(status({ savedUsd: 0.0347 }))
  expect(s.ok).toBe(true)
  expect(s.mode).toBe('models')
  expect(s.route?.handle).toBe('LARGE-1')
  expect(s.savedUsd).toBe(0.0347)
  expect(parseStatus(status()).savedUsd).toBeUndefined()
  const old = parseStatus('{"ok":true,"mode":"claude"}')
  expect(old.mode).toBe('claude')
  expect(old.rows).toEqual([])
  expect(old.route).toBeNull()
})

test('effortMap: the whole map, or why there is none', () => {
  expect(effortMap(parseStatus(status()).route)).toBe('medium→high high→medium xhigh→max')
  expect(effortMap(parseStatus(bare).route)).toBe('passes through')
  expect(effortMap(null)).toBe('passes through')
})

test('the band draws the strip on every surface, with the buttons beside it', async ($: any, on: any) => {
  const { ran } = await start($, on, status())
  for (const surface of ['desktop', 'vscode', 'terminal'] as const) {
    const ui = await mount($, surface)
    const buttons = (await ui.findAll({ type: 'Button' })).map((b: any) => b.props?.label ?? b.text ?? b.label)
    expect(buttons).toEqual(['▾ modmate', 'models', 'claude', '⚙ Settings', 'Copy session ID', 'Test models', 'Copy status', 'Refresh'])
    if (surface === 'desktop') {
      const svg = await ui.find({ type: 'Svg' })
      expect(String(svg?.props?.source)).toContain('sonnet → LAR…')
      expect(String(svg?.props?.source)).toContain('medium→high high→medium xhigh→max')
      expect(String(svg?.props?.alt)).toContain('health ok')
    } else {
      const t = await all(ui)
      expect(t).toContain('sonnet → LARGE-1')
      expect(t).toContain('z-ai/glm-5.3')
      expect(t).toContain('max → high')
      expect(t).toContain('medium→high high→medium xhigh→max')
      expect(t).toContain('2.3M')
      expect(t).toContain('41 req · 41% off Claude')
      expect(t).toContain('200k')
      expect(t).toContain('52k used · 26%')
      expect(t).toContain('ok')
      expect(t).toContain('images → FLASH-2')
      expect(t).toContain('haiku → FLASH-2 · sonnet → LARGE-1 · opus → Claude')
    }
    await ui.unmount()
  }
  // The status refresh ran the binary with argv only, no shell.
  expect(ran[0]).toEqual(['/bin/modmate', 'status', '--json', '--minutes', '1440', '--session', 'sid', '--model', 'claude-sonnet-5-5'])
})

test('a shim-rewritten id shows the handle once, never LARGE-1 → LARGE-1', async ($: any, on: any) => {
  await start($, on, status({ route: { model: 'LARGE-1', via: 'modmate', handle: 'LARGE-1', upstreamModel: 'z-ai/glm-5.3' } }))
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('LARGE-1')
  expect(t).not.toContain('LARGE-1 → LARGE-1')
  await ui.unmount()
})

test('a session answered by Claude says it is not routed', async ($: any, on: any) => {
  await start($, on, status({ mode: 'claude', route: { model: 'sonnet', via: 'claude' }, rows: [], totals: {} }))
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('sonnet → Claude')
  expect(t).toContain('not routed')
  expect(t).toContain('0 req · 0% off Claude')
  await ui.unmount()
})

test('the first problem shows in the health column', async ($: any, on: any) => {
  await start($, on, status({ ok: false, problems: ['claude: shim missing'] }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).toContain('claude: shim missing')
  await ui.unmount()
})

test('a status without effort map or context still draws', async ($: any, on: any) => {
  await start($, on, bare)
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('passes through')
  // route.context absent: the session's own window answers instead.
  expect(t).toContain('52k used · 26%')
  await ui.unmount()
})

test('without MODMATE_URL nothing is drawn', async ($: any, on: any) => {
  await start($, on, status(), null)
  const ui = await mount($)
  expect(await ui.find({ type: 'Text' })).toBeUndefined()
  expect(await ui.find({ type: 'Svg' })).toBeUndefined()
  await ui.unmount()
})

test('Test models lists each model until the next refresh', async ($: any, on: any) => {
  await start($, on, status())
  const ui = await mount($, 'vscode')
  await ui.press({ key: 'test' })
  for (let i = 0; i < 20; i++) await Promise.resolve()
  let t = await all(ui)
  expect(t).toContain('LARGE-1 ok 661ms')
  expect(t).toContain('FLASH-2 FAIL 429')
  await ui.press({ key: 'refresh' })
  t = await all(ui)
  expect(t).not.toContain('LARGE-1 ok 661ms')
  await ui.unmount()
})

test('the mode switch runs modmate mode, and the copies reach the clipboard', async ($: any, on: any) => {
  const { ran, copied, toasts } = await start($, on, status())
  const ui = await mount($, 'desktop')
  await ui.press({ key: 'claude' })
  expect(ran).toContainEqual(['/bin/modmate', 'mode', 'claude', '--session', 'sid'])
  await ui.press({ key: 'id' })
  expect(copied).toContain('sid')
  await ui.press({ key: 'copy' })
  expect(copied[1]).toContain('"ok"')
  expect(toasts).toContain('modmate status copied')
  await ui.unmount()
})

test('the band folds to one row, remembered for the next session, and unfolds', async ($: any, on: any) => {
  const kept: Record<string, unknown> = {}
  on('store.get', (_: any, e: any) => ({ value: kept[e.key] }))
  on('store.set', (_: any, e: any) => {
    kept[e.key] = e.value
    return { value: { isSet: true, version: 1 } }
  })
  await start($, on, status())
  const ui = await mount($, 'vscode')
  await ui.press({ key: 'toggle' })
  const labels = async () => (await ui.findAll({ type: 'Button' })).map((b: any) => b.props?.label ?? b.text ?? b.label)
  expect(await labels()).toEqual(['▸ modmate', 'Refresh'])
  const t = await all(ui)
  expect(t).toContain('sonnet → LARGE-1')
  expect(t).not.toContain('z-ai/glm-5.3')
  expect(kept.collapsed).toBe(true)
  await ui.press({ key: 'toggle' })
  expect((await labels())[0]).toBe('▾ modmate')
  expect(kept.collapsed).toBe(false)
  await ui.unmount()
})

test('Refresh reads opencode again before the status', async ($: any, on: any) => {
  const { ran } = await start($, on, status())
  const ui = await mount($, 'vscode')
  ran.length = 0
  await ui.press({ key: 'refresh' })
  expect(ran[0]).toEqual(['/bin/modmate', 'refresh'])
  expect(ran[1]?.slice(0, 3)).toEqual(['/bin/modmate', 'status', '--json'])
  await ui.unmount()
})

test('Settings sets the default for new sessions and switches opencode on', async ($: any, on: any) => {
  const { ran } = await start($, on, status({ defaultMode: 'models', opencode: { enabled: false, installed: true } }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).not.toContain('New sessions')
  await ui.press({ key: 'settings' })
  expect(await all(ui)).toContain('New sessions')
  await ui.press({ key: 'default-off' })
  expect(ran).toContainEqual(['/bin/modmate', 'mode', 'off'])
  await ui.press({ key: 'opencode' })
  expect(ran).toContainEqual(['/bin/modmate', 'opencode', 'on'])
  await ui.unmount()
})
