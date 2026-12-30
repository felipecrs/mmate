import { expect, test } from 'claude-code/testing'

import { effortMap, health, parseStatus, stripSvg, WIDTHS } from './format'

// The shape `mmate check --json` prints (captured from the binary): a failure carries its reason.
const CHECK = JSON.stringify([
  { handle: 'LARGE-1', provider: 't.ai', ok: true, status: '200', ms: 661, error: null },
  { handle: 'FLASH-2', provider: 't.ai', ok: true, status: '429', ms: 90, error: '429 Too Many Requests: slow down' },
  { handle: 'MINI-3', provider: 't.ai', ok: false, status: '401', ms: 80, error: '401 Unauthorized: bad key' },
])

// The full contract, with the fields a parallel session adds: effort map, context, maxOutput.
const status = (extra: Record<string, unknown> = {}) =>
  JSON.stringify({
    ok: true,
    mode: 'on',
    defaultMode: 'on',
    launchMode: 'on',
    bypass: false,
    opencode: { enabled: false, installed: true },
    windowMinutes: 1440,
    problems: [],
    checkedAt: 1796864249288,
    unrouted: [],
    route: {
      model: 'sonnet',
      via: 'mmate',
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
      haiku: { model: 'haiku', via: 'mmate', handle: 'FLASH-2', vision: true },
      sonnet: { model: 'sonnet', via: 'mmate', handle: 'LARGE-1', vision: false, imageModel: 'FLASH-2' },
      opus: { model: 'opus', via: 'claude' },
      fable: { model: 'fable', via: 'claude' },
    },
    totals: {
      claude: { requests: 59, inputTokens: 100000, outputTokens: 20000 },
      other: { requests: 41, inputTokens: 2000000, outputTokens: 300000 },
    },
    rows: [
      {
        target: 'gw',
        model: 'mmate-sonnet',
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
        model: 'mmate-haiku',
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

// A status from a mmate older than the parallel session: no effort map, no context.
const bare = status({
  route: { model: 'sonnet', via: 'mmate', handle: 'LARGE-1', upstreamModel: 'z-ai/glm-5.3' },
  rows: [{ target: 'gw', model: 'mmate-sonnet', handle: 'LARGE-1', requests: 3, failed: 0, p50Ms: 900, lastOk: true }],
})

// What the binary prints for a command other than status and check (captured from it).
const ANSWERS: Record<string, { exitCode: number; stdout: string; stderr: string }> = {
  'refresh': { exitCode: 0, stdout: "opencode's models reloaded (the router has them now)\n", stderr: '' },
}

// Everything the band reads from `$`, answered as the engine would; `ran` records every process.run.
const start = async ($: any, on: any, out: string, url: string | null = 'http://x', ran: string[][] = [], answers = ANSWERS) => {
  on('session.start', (_: any, e: any) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: 'sid' }))
  on('session.model', () => ({ value: 'claude-sonnet-5-5' }))
  on('env.get', (_: any, e: any) => ({ value: e.name === 'MMATE_BIN' ? '/bin/mmate' : (url ?? undefined) }))
  on('process.run', (_: any, e: any) => {
    const argv = e.argv as string[]
    ran.push(argv)
    const answer = answers[argv.slice(1).join(' ')]
    if (answer) return { value: answer }
    return { value: { exitCode: 0, stdout: argv.includes('check') ? CHECK : out, stderr: '' } }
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
  for (let i = 0; i < 100; i++) await Promise.resolve()
  return { ran, copied, toasts }
}

const mount = ($: any, surface: 'desktop' | 'vscode' | 'terminal' = 'desktop') =>
  $.ui.mount({ plugin: 'mmate', component: 'AbovePrompt', surface, props: { hasSurvey: false, bodyColumns: 80 } })

const all = async (ui: any) =>
  (await ui.findAll({ type: 'Text' })).map((t: any) => t.text).join('|')

test('parseStatus: a bad run keeps its reason, a missing field reads as empty', () => {
  const bad = parseStatus('nonsense', 'boom')
  expect(bad.problems[0]).toContain('boom')
  expect(bad.rows).toEqual([])
  const s = parseStatus(status({ savedUsd: 0.0347 }))
  expect(s.ok).toBe(true)
  expect(s.mode).toBe('on')
  expect(s.route?.handle).toBe('LARGE-1')
  expect(s.savedUsd).toBe(0.0347)
  expect(parseStatus(status()).savedUsd).toBeUndefined()
  const old = parseStatus('{"ok":true,"mode":"native"}')
  expect(old.mode).toBe('native')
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
    expect(buttons).toEqual(['▾ mmate', 'on', 'native', 'Reload models', '⚙ Settings'])
    if (surface === 'desktop') {
      const svg = await ui.find({ type: 'Svg' })
      expect(String(svg?.props?.source)).toContain('sonnet → LARGE-1')
      expect(String(svg?.props?.source)).toContain('medium→high high→medium xhigh→max')
      expect(String(svg?.props?.alt)).toContain('status ok')
    } else {
      const t = await all(ui)
      expect(t).toContain('sonnet → LARGE-1')
      expect(t).toContain('z-ai/glm-5.3')
      expect(t).toContain('max → high')
      expect(t).toContain('medium→high high→medium xhigh→max')
      expect(t).toContain('2.3M tok')
      expect(t).toContain('41% not on Claude')
      expect(t).toContain('200k')
      expect(t).toContain('52k used · 26%')
      expect(t).toContain('ok')
      expect(t).toContain('images → FLASH-2')
      expect(t).toContain('haiku → FLASH-2 · sonnet → LARGE-1 · opus → Claude · fable → Claude')
    }
    await ui.unmount()
  }
  // The status refresh ran the binary with argv only, no shell.
  expect(ran[0]).toEqual(['/bin/mmate', 'status', '--json', '--minutes', '1440', '--session', 'sid', '--model', 'claude-sonnet-5-5'])
})

test('a flagged claim gets its own line, and a mark when the band is folded', async ($: any, on: any) => {
  const claims = [
    { claim: 'it builds', why: 'no build ran' },
    { claim: 'tests: passed', why: 'no test ran' },
  ]
  await start($, on, status({ claimCheck: true, claims }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).toContain('⚑ 2 unbacked claims, the last one: "tests: passed" (no test ran)')
  await ui.press({ key: 'toggle' })
  const folded = await all(ui)
  expect(folded).toContain('⚑')
  expect(folded).not.toContain('tests: passed')
  await ui.unmount()
})

test('a shim-rewritten id shows the handle once, never LARGE-1 → LARGE-1', async ($: any, on: any) => {
  await start($, on, status({ route: { model: 'LARGE-1', via: 'mmate', handle: 'LARGE-1', upstreamModel: 'z-ai/glm-5.3' } }))
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('LARGE-1')
  expect(t).not.toContain('LARGE-1 → LARGE-1')
  await ui.unmount()
})

test('a session answered by Claude says it is not routed', async ($: any, on: any) => {
  await start($, on, status({ mode: 'native', route: { model: 'sonnet', via: 'claude' }, rows: [], totals: {} }))
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('sonnet → Claude')
  expect(t).toContain('not routed')
  expect(t).toContain('0% not on Claude')
  await ui.unmount()
})

test('the first problem shows in the status column', async ($: any, on: any) => {
  await start($, on, status({ ok: false, problems: ['claude: shim missing'] }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).toContain('claude: shim missing')
  await ui.unmount()
})

test("with no problem listed, a failing model's last error shows in the status column", () => {
  const s = parseStatus(
    status({
      rows: [
        { target: 'gw', model: 'm', handle: 'custom/old', requests: 1, failed: 1, p50Ms: 1, lastAgoSec: 900, lastOk: false, lastError: 'HTTP 500' },
        { target: 'gw', model: 'm', handle: 'custom/big', requests: 3, failed: 1, p50Ms: 1, lastAgoSec: 5, lastOk: false, lastError: 'HTTP 429' },
        { target: 'gw', model: 'm', handle: 'custom/ok', requests: 3, failed: 0, p50Ms: 1, lastAgoSec: 1, lastOk: true },
      ],
    }),
  )
  expect(health(s)).toEqual({ ok: false, value: 'custom/big: HTTP 429', images: 'images → FLASH-2' })
  expect(health(parseStatus(status())).value).toBe('ok')
})

test('every column of the strip sits inside the drawing and shows its usual text whole', () => {
  // The longest text each column usually holds; Chrome draws the widest of them in 150px and 193px (format.ts).
  const cols = [
    { key: 'route', label: 'route', value: 'sonnet → custom/big', sub: 'z-ai/glm-5.3 · openrouter' },
    { key: 'effort', label: 'effort', value: 'max → high', sub: 'medium→high high→medium xhigh→max' },
    { key: 'speed', label: 'speed', value: '123 tok/s', sub: 'first token 1.2s' },
    { key: 'price', label: 'Claude list price', value: '$12.34 avoided', sub: '41% not on Claude' },
    { key: 'context', label: 'context', value: '200k', sub: '52k used · 26%' },
    { key: 'status', label: 'status', value: 'ok', sub: 'images → custom/fast', tone: 'success' as const },
  ]
  const svg = stripSvg(cols)
  const width = Number(/width="(\d+)"/.exec(svg)![1])
  const xs = [...svg.matchAll(/<text class="l" x="([\d.]+)"/g)].map(m => Number(m[1]))
  expect(xs).toHaveLength(WIDTHS.length)
  expect(xs).toHaveLength(cols.length)
  for (const x of xs) expect(x).toBeLessThan(width)
  expect(svg).not.toContain('…')
  for (const c of cols) expect(svg).toContain(c.sub)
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

// `mmate status --json` on a machine where Desktop updated Claude Code (captured from the binary, paths shortened).
const UNROUTED = ['C:\\Users\\u\\AppData\\Local\\Claude-Data\\claude_x\\claude-code\\2.1.337\\898e4a1935ae\\claude.exe']

test('without MMATE_URL, with Desktop binaries outside mmate, a red line offers Repair', async ($: any, on: any) => {
  const { ran, toasts } = await start($, on, status({ ok: false, unrouted: UNROUTED }), null)
  expect(ran[0]).toEqual(['/bin/mmate', 'status', '--json'])
  const ui = await mount($)
  expect(await all(ui)).toContain('This session is not using mmate: Claude Desktop updated Claude Code')
  expect(await ui.find({ type: 'Svg' })).toBeUndefined()
  await ui.press({ key: 'repair' })
  expect(ran).toContainEqual(['/bin/mmate', 'install', 'desktop'])
  expect(toasts[0]).toContain('start a new session')
  await ui.unmount()
})

// A terminal session started without the shim is the user's choice: the band says nothing.
for (const [why, extra] of [
  ['Desktop is routed', {}],
  ['MMATE_BYPASS is set', { unrouted: UNROUTED, bypass: true }],
  ['sessions here start with route off', { unrouted: UNROUTED, launchMode: 'off' }],
] as const) {
  test(`without MMATE_URL nothing is drawn when ${why}`, async ($: any, on: any) => {
    await start($, on, status(extra), null)
    const ui = await mount($)
    expect(await ui.find({ type: 'Text' })).toBeUndefined()
    await ui.unmount()
  })
}

test('without MMATE_URL nothing is drawn when mmate does not answer', async ($: any, on: any) => {
  await start($, on, 'mmate: command not found', null)
  const ui = await mount($)
  expect(await ui.find({ type: 'Text' })).toBeUndefined()
  await ui.unmount()
})

test('Check models lists each model until the next refresh', async ($: any, on: any) => {
  await start($, on, status())
  const ui = await mount($, 'vscode')
  await ui.press({ key: 'settings' })
  await ui.press({ key: 'check' })
  for (let i = 0; i < 20; i++) await Promise.resolve()
  let t = await all(ui)
  expect(t).toContain('LARGE-1 ok 661ms')
  expect(t).toContain('FLASH-2 throttled: 429 Too Many Requests: slow down')
  expect(t).toContain('MINI-3 FAIL 401 Unauthorized: bad key')
  await ui.press({ key: 'reload' })
  t = await all(ui)
  expect(t).not.toContain('LARGE-1 ok 661ms')
  await ui.unmount()
})

test('the mode switch runs mmate mode, and Copy status reaches the clipboard', async ($: any, on: any) => {
  const { ran, copied, toasts } = await start($, on, status())
  const ui = await mount($, 'desktop')
  await ui.press({ key: 'native' })
  expect(ran).toContainEqual(['/bin/mmate', 'mode', 'native', '--session', 'sid'])
  await ui.press({ key: 'on' })
  expect(ran).toContainEqual(['/bin/mmate', 'mode', 'on', '--session', 'sid'])
  await ui.press({ key: 'settings' })
  await ui.press({ key: 'copy' })
  expect(copied[0]).toContain('"ok"')
  expect(toasts).toContain('mmate status copied')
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
  expect(await labels()).toEqual(['▸ mmate', 'Reload models'])
  const t = await all(ui)
  expect(t).toContain('sonnet → LARGE-1')
  expect(t).not.toContain('z-ai/glm-5.3')
  expect(kept.collapsed).toBe(true)
  await ui.press({ key: 'toggle' })
  expect((await labels())[0]).toBe('▾ mmate')
  expect(kept.collapsed).toBe(false)
  await ui.unmount()
})

test('Reload models reads opencode again before the status, and says so', async ($: any, on: any) => {
  const { ran, toasts } = await start($, on, status())
  const ui = await mount($, 'vscode')
  ran.length = 0
  await ui.press({ key: 'reload' })
  expect(ran[0]).toEqual(['/bin/mmate', 'refresh'])
  expect(ran[1]?.slice(0, 3)).toEqual(['/bin/mmate', 'status', '--json'])
  expect(toasts).toContain("opencode's models reloaded (the router has them now)")
  await ui.unmount()
})

test('Settings sets the default for new sessions and switches opencode on', async ($: any, on: any) => {
  const { ran } = await start($, on, status({ defaultMode: 'on', opencode: { enabled: false, installed: true } }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).not.toContain('Default for new sessions')
  await ui.press({ key: 'settings' })
  expect(await all(ui)).toContain('Default for new sessions')
  await ui.press({ key: 'default-off' })
  expect(ran).toContainEqual(['/bin/mmate', 'mode', 'off'])
  await ui.press({ key: 'opencode-on' })
  expect(ran).toContainEqual(['/bin/mmate', 'opencode', 'on'])
  await ui.unmount()
})


test('the opencode switch reports a failed command instead of success', async ($: any, on: any) => {
  const failing = { ...ANSWERS, 'opencode on': { exitCode: 1, stdout: '', stderr: 'mmate: cannot read opencode config' } }
  const { toasts } = await start($, on, status(), 'http://x', [], failing)
  const ui = await mount($, 'vscode')
  await ui.press({ key: 'settings' })
  await ui.press({ key: 'opencode-on' })
  expect(toasts).toContain('opencode on failed: mmate: cannot read opencode config')
  expect(toasts).not.toContain("using opencode's models")
  await ui.unmount()
})

test("at Claude's usage limit the band says which model answers, once as a toast", async ($: any, on: any) => {
  const moved = status({
    limit: { model: 'LARGE-1', until: 1796864249 },
    route: { model: 'claude-sonnet-5-5', via: 'mmate', handle: 'LARGE-1' },
  })
  const { toasts } = await start($, on, moved)
  const ui = await mount($, 'vscode')
  const t = await all(ui)
  expect(t).toContain('claude-sonnet-5-5 → LARGE-1')
  expect(t).toContain("Claude's usage limit is reached: LARGE-1 answers until")
  expect(toasts.filter(x => x.includes('usage limit'))).toHaveLength(1)
  await ui.unmount()
})

test('after a command kept failing the band says which model was asked', async ($: any, on: any) => {
  const { toasts } = await start($, on, status({ stuck: { model: 'BIG-1', requests: 3 } }))
  const ui = await mount($, 'vscode')
  expect(await all(ui)).toContain('A command kept failing. Requests sent to BIG-1: 3')
  expect(toasts.filter(x => x.includes('kept failing'))).toHaveLength(1)
  await ui.unmount()
})

test("the band says back on Claude only once the limit's time has passed", async ($: any, on: any) => {
  const key = 'status --json --minutes 1440 --session sid --model claude-sonnet-5-5'
  const say = (limit: unknown) => ({ exitCode: 0, stdout: status({ limit, route: { model: 'claude-sonnet-5-5', via: 'claude' } }), stderr: '' })
  const until = (seconds: number) => ({ model: 'LARGE-1', until: Math.floor(Date.now() / 1000) + seconds })
  const answers = { ...ANSWERS, [key]: say(until(3600)) }
  const { toasts } = await start($, on, '', 'http://x', [], answers)
  const ui = await mount($)
  const resets = () => toasts.filter(x => x.includes('has reset')).length
  // Gone before its time (`/model`, `native`, a router restart): the limit has not reset.
  answers[key] = say(null)
  await ui.press({ key: 'reload' })
  expect(resets()).toBe(0)
  answers[key] = say(until(-1))
  await ui.press({ key: 'reload' })
  answers[key] = say(null)
  await ui.press({ key: 'reload' })
  expect(resets()).toBe(1)
  await ui.unmount()
})
