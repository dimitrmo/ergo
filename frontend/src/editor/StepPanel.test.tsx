import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useEffect, useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { Backend, entities, refuse, schemas } from '../test/backend.ts'
import { EditorContext, type ErgoNode } from './model.ts'
import { StepPanel } from './StepPanel.tsx'

let backend: Backend
beforeEach(() => {
  backend = new Backend()
})

const byType = new Map(schemas.map((s) => [s.type, s]))
let config: Record<string, unknown>
let label: string | undefined

/** The panel for one step, keeping its settings as the editor does. */
function Harness({ type, start, upstream }: { type: string; start: Record<string, unknown>; upstream: string[] }) {
  const [data, setData] = useState<ErgoNode['data']>({ nodeType: type, config: start })
  useEffect(() => {
    config = data.config
    label = data.label
  }, [data])
  const node: ErgoNode = { id: 'n1', type: 'ergo', position: { x: 0, y: 0 }, data }
  const context = {
    schemas: byType, entities, results: new Map(), runKey: '', runShown: false, stale: new Set<string>(), issues: new Map(), connected: new Set<string>(), onAddAfter: () => {},
  }
  return (
    <EditorContext.Provider value={context}>
      <StepPanel node={node} upstream={upstream.map((t) => byType.get(t)!)} onChange={(p) => setData((d) => ({ ...d, ...p }))} onDelete={() => {}} onClose={() => {}} />
    </EditorContext.Provider>
  )
}
const panel = (type: string, start: Record<string, unknown> = {}, upstream = ['trigger.state']) => {
  config = start
  return render(<Harness type={type} start={start} upstream={upstream} />)
}
const click = (text: string | RegExp) => userEvent.click(screen.getByRole('button', { name: text }))
const field = (name: string) => within(screen.getByText(name, { selector: '.label' }).closest('.field')! as HTMLElement)
const type = (name: string, value: string) => fireEvent.change(field(name).getAllByRole('textbox')[0], { target: { value } })

// Settings can hold any JSON after an import. Every form must open with them.
it('every form opens with any settings', async () => {
  const odd = [null, 7, true, '', 'x', [], {}]
  const keys = ['entity_id', 'to', 'from', 'cron', 'topic', 'payload', 'qos', 'action', 'data', 'rules', 'match', 'jsonata', 'expression', 'fields', 'path', 'amount', 'unit', 'timeout', 'url', 'method', 'auth', 'headers', 'query', 'form', 'body', 'body_type', 'format', 'template', 'message', 'service', 'state', 'a', 'b']
  for (const { type } of schemas)
    for (const value of odd)
      for (const mode of ['rules', 'jsonata', 'expression']) {
        const view = panel(type, { mode, ...Object.fromEntries(keys.map((k) => [k, value])) })
        for (const more of screen.queryAllByText('More options')) fireEvent.click(more)
        view.unmount()
      }
})

describe('triggers', () => {
  it('state: picks an entity by searching, then a state', async () => {
    panel('trigger.state')
    const search = screen.getByPlaceholderText(/Search: kitchen/)
    await userEvent.type(search, 'zzz')
    expect(screen.getByText('Nothing matches that.')).toBeTruthy()
    await userEvent.clear(search)
    await userEvent.type(search, 'e{ArrowDown}{ArrowUp}{ArrowDown}{Enter}')
    expect(config.entity_id).toBe('select.mode')
    await click('boost')
    expect(config.to).toBe('boost')
    await click('Something else…')
    fireEvent.change(document.querySelector('.chip-input')!, { target: { value: 'custom' } })
    expect(config.to).toBe('custom')
    await click('Anything')
    expect(config.to).toBe('')
    // Changing it, and changing one's mind.
    await userEvent.click(screen.getByText('Change'))
    await userEvent.keyboard('{Escape}')
    expect(config.entity_id).toBe('select.mode')
    await userEvent.click(screen.getByText('Change'))
    await userEvent.click(screen.getByText('Temperature'))
    expect(config.entity_id).toBe('sensor.temp')
    expect(screen.getByText('21 °C')).toBeTruthy()
    await click('More options')
    fireEvent.change(screen.getByPlaceholderText('e.g. morning'), { target: { value: 'my trigger' } })
    expect(label).toBe('my_trigger')
  })

  it('schedule: every kind writes a cron, with a preview', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
    const pick = (name: string) => user.click(screen.getByRole('button', { name }))
    backend.on('POST api/cron/preview', ({ body }) => (body.cron === 'nope' ? refuse(422, 'not a cron') : { next: ['2026-12-28T07:00:00Z'], time_zone: 'Europe/Athens' }))
    panel('trigger.cron', { cron: '0 7 * * *' })
    await act(() => vi.advanceTimersByTimeAsync(300))
    await screen.findByText(/time zone \(Europe\/Athens\)/)
    fireEvent.change(document.querySelector('input[type=time]')!, { target: { value: '18:30' } })
    for (const [name, cron] of [['Weekdays', '30 18 * * 1-5'], ['Weekends', '30 18 * * 0,6'], ['Once a week', '30 18 * * 1'], ['Every hour', '0 * * * *'], ['Every few minutes', '*/5 * * * *'], ['30 min', '*/30 * * * *'], ['Every day', '0 7 * * *']]) {
      await pick(name)
      expect(config.cron, name).toBe(cron)
    }
    await pick('Once a week')
    await user.selectOptions(screen.getByRole('combobox'), 'Friday')
    expect(config.cron).toBe('0 7 * * 5')
    await pick('Every hour')
    fireEvent.change(screen.getByRole('spinbutton'), { target: { value: '99' } })
    expect(config.cron).toBe('59 * * * *')
    await pick('Custom')
    type('Cron expression', 'nope')
    await act(() => vi.advanceTimersByTimeAsync(300))
    await screen.findByText(/doesn't parse: not a cron/)
  })

  it('mqtt and by hand', async () => {
    const view = panel('trigger.mqtt')
    type('Topic', 'a/#')
    type('Only when the message is', 'on')
    expect(config).toEqual({ topic: 'a/#', payload: 'on' })
    view.unmount()
    panel('trigger.manual')
    expect(screen.getByText(/whenever you press Try it/)).toBeTruthy()
  })
})

describe('Home Assistant', () => {
  const actions = {
    light: { turn_on: { target: { entity: [{ domain: ['light'] }] }, fields: { brightness: { example: 40 }, flash: { required: true } } } },
    weather: { get_forecasts: { response: { optional: false } } },
    notify: { send_message: {}, persistent_notification: {}, mobile_app_pixel: {}, family: {} },
  }

  // The catalog is fetched once per page, so the failure has to come first.
  it('says when the actions cannot be loaded, and still lets you type one', async () => {
    backend.on('GET api/ha/actions', () => refuse(503, 'HA is away'))
    const view = panel('ha.action')
    await screen.findByText(/HA is away/)
    fireEvent.change(screen.getByPlaceholderText('light.turn_on'), { target: { value: 'light.turn_off' } })
    expect(config.action).toBe('light.turn_off')
    view.unmount()
    panel('ha.notify')
    await screen.findByText(/HA is away/)
  })

  it('picks an action, its targets and its options', async () => {
    backend.on('GET api/ha/actions', () => actions)
    panel('ha.action')
    const search = await screen.findByPlaceholderText(/Search: turn on light/)
    await userEvent.type(search, 'nothing like this')
    expect(screen.getByText('No action matches that.')).toBeTruthy()
    await userEvent.clear(search)
    await userEvent.type(search, 'on light{ArrowDown}{ArrowUp}{Enter}')
    expect(config.action).toBe('light.turn_on')
    // Only lights are offered.
    expect(screen.queryByText('Temperature')).toBeNull()
    await userEvent.click(screen.getByText('Hall light'))
    expect(config.entity_id).toBe('light.hall')
    await click('+ brightness')
    await click('+ flash *')
    expect(JSON.parse(config.data as string)).toEqual({ brightness: 40, flash: '' })
    type('Options', '{"x": {{ input.x }}}')
    await click('+ brightness')
    expect(config.data).toBe('{"x": {{ input.x }}}')
    type('Options', '{"x": ')
    await click('+ brightness')
    expect(config.data).toBe('{"x": ')
    await click('More options')
    type('Entities as text', 'light.hall, sensor.temp')
    expect(screen.getByText(/can't act on Temperature/)).toBeTruthy()
    await click('Remove sensor.temp')
    expect(config.entity_id).toBe('light.hall')
    await click('Add another')
    expect(screen.getByPlaceholderText(/Search: kitchen/)).toBeTruthy()
    await userEvent.click(screen.getByRole('switch'))
    expect(config.response).toBe(true)
    // One that must be asked for its answer.
    await userEvent.click(screen.getByText('Change'))
    await userEvent.click(screen.getByText('Get forecasts'))
    expect(config).toMatchObject({ action: 'weather.get_forecasts', response: true })
    expect(screen.getByText(/This action answers with data/)).toBeTruthy()
  })

  it('notifies phones first', async () => {
    panel('ha.notify')
    await screen.findByText('Phone: pixel')
    const names = [...document.querySelectorAll('.field .chip:not(.small)')].map((c) => c.textContent)
    expect(names).toEqual(['Phone: pixel', 'family', 'Home Assistant’s notifications'])
    await click('Phone: pixel')
    type('Title', 'T')
    type('Message', 'M')
    expect(config).toEqual({ service: 'notify.mobile_app_pixel', title: 'T', message: 'M' })
    await click('More options')
    type('Notify action as text', 'notify.x')
    expect(config.service).toBe('notify.x')
  })
})

describe('flow', () => {
  it('delay and wait until', async () => {
    const view = panel('flow.delay', { amount: 5 })
    fireEvent.change(screen.getByRole('spinbutton'), { target: { value: '1.5' } })
    await click('Hours')
    expect(config).toEqual({ amount: 1.5, unit: 'hours' })
    fireEvent.change(screen.getByRole('spinbutton'), { target: { value: '' } })
    expect(config.amount).toBe('')
    view.unmount()
    panel('flow.wait', { entity_id: 'light.hall' })
    await click('on')
    await click('Seconds')
    fireEvent.change(screen.getByRole('spinbutton'), { target: { value: '9' } })
    expect(config).toEqual({ entity_id: 'light.hall', state: 'on', unit: 'seconds', timeout: 9 })
  })

  it('if: values, time, days and the sun', async () => {
    panel('flow.if')
    await click('Add rule')
    const inputs = () => [...document.querySelectorAll<HTMLInputElement>('.rules input')]
    fireEvent.change(inputs()[0], { target: { value: 'to' } })
    fireEvent.change(inputs()[1], { target: { value: 'on' } })
    expect(config.rules).toEqual([{ field: 'to', op: 'equals', value: 'on' }])
    const [kind, op] = screen.getAllByRole('combobox')
    await userEvent.selectOptions(op, 'is set')
    expect(inputs()).toHaveLength(1)
    await userEvent.selectOptions(kind, 'The time')
    fireEvent.change(inputs()[0], { target: { value: '21:00' } })
    fireEvent.change(inputs()[1], { target: { value: '06:00' } })
    expect(config.rules).toEqual([{ kind: 'time', after: '21:00', before: '06:00' }])
    await userEvent.selectOptions(screen.getByRole('combobox'), 'The day')
    await click('Mon')
    await click('Sun')
    expect(config.rules).toEqual([{ kind: 'weekday', days: [2, 3, 4, 5, 0] }])
    await userEvent.selectOptions(screen.getByRole('combobox'), 'The sun')
    await click('Sun is up')
    expect(config.rules).toEqual([{ kind: 'sun', sun: 'up' }])
    await click('Add rule')
    await click('Any rule matches')
    expect(config.match).toBe('any')
    await userEvent.click(screen.getAllByLabelText('Remove rule')[0])
    expect(config.rules).toHaveLength(1)
    await click('JSONata')
    type('Yes when', 'a = 1')
    await click('Template')
    type('Template', '{{ x }}')
    expect(config).toMatchObject({ mode: 'expression', jsonata: 'a = 1', expression: '{{ x }}' })
  })
})

describe('web and data', () => {
  it('request: method, body, sign-in and extras', async () => {
    panel('http.request')
    type('Address', 'https://x.io')
    await click('PUT')
    await userEvent.click(field('Body').getByText('JSON'))
    fireEvent.change(document.querySelector('textarea')!, { target: { value: '{"a": -1.5e3, "b": [true, {{ x | upper }}], {# note #} "c": nope' } })
    await userEvent.click(field('Body').getByText('Form'))
    await click('Add field')
    fireEvent.change(document.querySelectorAll('.pair input')[0], { target: { value: 'k' } })
    expect(config.form).toEqual([{ key: 'k', value: '' }])
    await userEvent.click(document.querySelector('.pair button')!)
    expect(config.form).toEqual([])
    await userEvent.click(field('Body').getByText('Text'))
    type('Content type', 'text/csv')
    await click('Bearer token')
    fireEvent.change(document.querySelector('input[type=password]')!, { target: { value: 't' } })
    await click('Username & password')
    type('Username', 'u')
    fireEvent.change(document.querySelector('input[type=password]')!, { target: { value: 'p' } })
    await click('API key header')
    type('Header', 'X-Key')
    fireEvent.change(document.querySelector('input[type=password]')!, { target: { value: 'v' } })
    expect(config.auth).toEqual({ type: 'header', token: 't', username: 'u', password: 'p', header: 'X-Key', value: 'v' })
    await click('More options')
    await click('Add parameter')
    await click('Add header')
    const [timeout, size] = screen.getAllByRole('spinbutton')
    fireEvent.change(timeout, { target: { value: '9' } })
    fireEvent.change(size, { target: { value: '2' } })
    const [redirects, fail] = screen.getAllByRole('switch')
    await userEvent.click(redirects)
    await userEvent.click(fail)
    await userEvent.click(field('Read the response as').getByText('Text'))
    expect(config).toMatchObject({ method: 'PUT', url: 'https://x.io', body_type: 'text', content_type: 'text/csv', timeout_s: 9, max_mb: 2, follow_redirects: false, fail_on_status: false, response: 'text' })
    await click('GET')
    expect(screen.queryByText('Body', { selector: '.label' })).toBeNull()
  })

  it('download, parse and publish', async () => {
    let view = panel('http.download')
    type('Address', 'https://x.io/feed')
    expect(config.url).toBe('https://x.io/feed')
    view.unmount()
    view = panel('data.parse')
    await click('CSV')
    expect(config.format).toBe('csv')
    view.unmount()
    panel('mqtt.publish')
    type('Topic', 'a/b')
    await click('+ To')
    await click('+ All input as JSON')
    await click('More options')
    await click('At least once')
    await userEvent.click(screen.getByRole('switch'))
    expect(config).toEqual({ topic: 'a/b', payload: expect.stringContaining('{{ input.to }}'), qos: '1', retain: true })
  })

  it('filter, map and compose', async () => {
    let view = panel('data.filter')
    type('Which list?', '$.items')
    await click('JSONata')
    type('Keep an item when', 'a')
    await click('Template')
    await click('+ Item')
    expect(config).toEqual({ path: '$.items', mode: 'expression', jsonata: 'a', expression: '{{ item }}' })
    view.unmount()
    view = panel('data.map')
    type('From', '$')
    await click('Add field')
    fireEvent.change(document.querySelectorAll('.pair input')[1], { target: { value: '$.title' } })
    expect(config.fields).toEqual([{ name: '', value: '$.title' }])
    await click('JSONata')
    type('Expression', 'x')
    expect(config).toMatchObject({ mode: 'jsonata', expression: 'x' })
    view.unmount()
    panel('text.compose', {}, ['data.filter'])
    await click('+ First item')
    await click('JSON')
    expect(config).toEqual({ template: '{{ input.items[0] }}', format: 'json' })
  })

  it('a step type without a form of its own gets one from its fields', async () => {
    panel('x.new')
    type('A text', 'hello')
    await click('two')
    await userEvent.click(screen.getByRole('switch'))
    expect(config).toEqual({ a: 'hello', b: 'two', c: true })
  })
})

describe('web push', () => {
  const me = { id: 'p1', name: 'Chrome on Linux', endpoint: 'https://push/1' }
  let subscribed: { endpoint: string } | null
  let subscriptions: (typeof me)[]
  const unsubscribe = vi.fn(async () => ((subscribed = null), true))

  function browser(permission: NotificationPermission = 'granted') {
    const subscription = () => subscribed && { ...subscribed, unsubscribe, toJSON: () => subscribed }
    const registration = { pushManager: { getSubscription: async () => subscription(), subscribe: async () => ((subscribed = { endpoint: me.endpoint }), subscription()) } }
    vi.stubGlobal('isSecureContext', true)
    vi.stubGlobal('PushManager', class {})
    vi.stubGlobal('Notification', { requestPermission: async () => permission })
    Object.defineProperty(navigator, 'serviceWorker', { configurable: true, value: { register: async () => registration, ready: Promise.resolve(registration), getRegistration: async () => registration } })
  }

  beforeEach(() => {
    subscribed = null
    subscriptions = []
    backend
      .on('GET api/push', () => ({ public_key: 'QUJD', urgencies: ['normal', 'high'], subscriptions }))
      .on('POST api/push/subscriptions', ({ body }) => ((subscriptions = [{ ...me, name: body.name }]), { id: 'p1' }))
      .on('DELETE api/push/subscriptions/p1', () => ((subscriptions = []), {}))
      .on('POST api/push/subscriptions/p1/test', () => refuse(502, 'the push service said no'))
  })

  it('turns this browser on, tests it and turns it off', async () => {
    browser()
    panel('push.send', { to: 'someone-gone' })
    await screen.findByText(/That browser turned notifications off/)
    fireEvent.change(await screen.findByLabelText('Name for this browser'), { target: { value: 'My laptop' } })
    await click('Turn on here')
    await screen.findByText('Notifications are on for this browser.')
    await screen.findByText('My laptop', { selector: 'strong' })
    await click('Send a test')
    await screen.findByText('the push service said no')
    await click('My laptop')
    expect(config.to).toBe('p1')
    await click('All browsers (1)')
    await click('Turn off here')
    await screen.findByText('Turned off here.')
    expect(unsubscribe).toHaveBeenCalled()
    await click('High')
    type('Message', 'Hi')
    await click('More options')
    type('Opens', 'https://x')
    expect(config).toEqual({ to: 'all', urgency: 'high', message: 'Hi', url: 'https://x' })
  })

  it('says why when it cannot', async () => {
    browser('denied')
    const view = panel('push.send')
    await userEvent.click(await screen.findByRole('button', { name: 'Turn on here' }))
    await screen.findByText(/Notifications are blocked/)
    view.unmount()
    vi.stubGlobal('isSecureContext', false)
    panel('push.send')
    await screen.findByText(/need Home Assistant over HTTPS/)
  })

  it('says when the browsers cannot be loaded', async () => {
    backend.on('GET api/push', () => refuse(500, 'no list'))
    panel('push.send')
    await waitFor(() => screen.getByText(/Couldn't load the browsers: no list/))
  })
})
