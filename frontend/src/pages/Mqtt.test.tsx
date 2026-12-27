import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { MqttMessage, MqttMessages } from '../api.ts'
import { Backend, later, refuse } from '../test/backend.ts'
import { Mqtt } from './Mqtt.tsx'

const message = (seq: number, over: Partial<MqttMessage> = {}): MqttMessage => ({
  seq, at: '2026-12-01T10:00:00Z', direction: 'received', topic: `t/${seq}`, payload: `p${seq}`, binary: false, truncated: false, bytes: 2, qos: 0, retain: false, ...over,
})

let backend: Backend
let log: MqttMessage[]
let page: Omit<MqttMessages, 'seq' | 'messages'>
let user: ReturnType<typeof userEvent.setup>
const tick = (ms = 1000) => act(() => vi.advanceTimersByTimeAsync(ms))
/** What the backend answers: everything after `after`. */
const answer = (after: number): MqttMessages => ({ ...page, seq: log.at(-1)?.seq ?? 0, messages: log.filter((m) => m.seq > after) })
const topics = () => screen.queryAllByRole('row').slice(1).map((r) => within(r).getAllByRole('cell')[2].textContent)

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
  backend = new Backend()
  log = [message(1), message(2, { direction: 'sent', payload: '' }), message(3, { binary: true, bytes: 2048, retain: true })]
  page = { status: { configured: true, connected: true, broker: 'core:1883', error: null }, filter: null }
  backend.on('GET api/mqtt/messages', ({ query }) => answer(Number(query.get('after'))))
})

describe('the live list', () => {
  it('adds new messages on top and filters them', async () => {
    render(<Mqtt />)
    await waitFor(() => expect(topics()).toEqual(['t/3', 't/2', 't/1']))
    log.push(message(4))
    await tick()
    expect(topics()).toEqual(['t/4', 't/3', 't/2', 't/1'])
    await user.click(screen.getByRole('button', { name: 'Sent' }))
    expect(topics()).toEqual(['t/2'])
    await user.click(screen.getByRole('button', { name: 'All' }))
    await user.type(screen.getByPlaceholderText('Search topics and payloads'), 'P4')
    expect(topics()).toEqual(['t/4'])
    await user.type(screen.getByPlaceholderText('Search topics and payloads'), 'zzz')
    await screen.findByText('No messages match.')
    await user.clear(screen.getByPlaceholderText('Search topics and payloads'))
    await user.click(within(screen.getByLabelText('Topics')).getByText('t/1'))
    expect(topics()).toEqual(['t/1'])
    await user.click(screen.getByText('All topics'))
    expect(topics()).toHaveLength(4)
  })

  it('a slow answer does not show messages twice', async () => {
    const slow = later<MqttMessages>()
    backend.on('GET api/mqtt/messages', ({ query }) => slow.promise.then(() => answer(Number(query.get('after')))))
    render(<Mqtt />)
    await tick(3000)
    slow.resolve(answer(0))
    await waitFor(() => expect(topics()).toEqual(['t/3', 't/2', 't/1']))
    await tick(100)
    expect(topics()).toEqual(['t/3', 't/2', 't/1'])
  })

  it('starts over when ergo restarted, without losing what came since', async () => {
    render(<Mqtt />)
    await waitFor(() => expect(topics()).toHaveLength(3))
    log = [message(1, { topic: 'after/restart' })]
    await tick()
    await tick()
    expect(topics()).toEqual(['after/restart'])
  })

  it('an error goes away when ergo is back', async () => {
    backend.down('GET api/mqtt/messages')
    render(<Mqtt />)
    await screen.findByText('Failed to fetch')
    backend.on('GET api/mqtt/messages', () => answer(0))
    await tick()
    expect(screen.queryByText('Failed to fetch')).toBeNull()
  })

  it('pauses and resumes', async () => {
    render(<Mqtt />)
    await waitFor(() => expect(topics()).toHaveLength(3))
    await user.click(screen.getByText('Pause'))
    log.push(message(4))
    await tick()
    expect(topics()).toHaveLength(3)
    await user.click(screen.getByText('Resume (1 new)'))
    expect(topics()).toHaveLength(4)
  })

  it('clears', async () => {
    backend.on('DELETE api/mqtt/messages', () => refuse(500, 'no'))
    render(<Mqtt />)
    await waitFor(() => expect(topics()).toHaveLength(3))
    await user.click(screen.getByText('Clear'))
    await screen.findByText('no')
    expect(topics()).toHaveLength(3)
    backend.on('DELETE api/mqtt/messages', () => ({}))
    await user.click(screen.getByText('Clear'))
    await screen.findByText(/No messages yet/)
  })
})

describe('one message', () => {
  it('shows it whole, and sends it again', async () => {
    log.push(message(4, { payload: '{"on":true}', bytes: 11, truncated: true, qos: 1 }))
    const copied = vi.fn()
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copied } })
    render(<Mqtt />)
    await user.click(await screen.findByRole('cell', { name: 't/4' }))
    expect(document.querySelector('pre.json')!.textContent).toBe('{\n  "on": true\n}')
    expect(screen.getByText(/cut to the first 16 KB/)).toBeTruthy()
    await user.click(screen.getByText('Copy payload'))
    expect(copied).toHaveBeenCalledWith('{"on":true}')
    await user.click(screen.getByText('Send again…'))
    expect((screen.getByLabelText('Topic') as HTMLInputElement).value).toBe('t/4')
    await user.keyboard('{Escape}')
    expect(document.querySelector('.db-row')).toBeNull()
    // Bytes that aren't text can't be typed again.
    await user.click(screen.getByRole('cell', { name: 't/3' }))
    expect((screen.getByText('Send again…') as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByText(/retained by the broker/)).toBeTruthy()
  })
})

describe('publishing and watching', () => {
  it('publishes what was typed, and only to a real topic', async () => {
    backend.on('POST api/mqtt/publish', () => refuse(502, 'broker away'))
    render(<Mqtt />)
    await waitFor(() => expect((screen.getByText('Publish') as HTMLButtonElement).disabled).toBe(false))
    await user.click(screen.getByText('Publish'))
    const send = screen.getByText('Send') as HTMLButtonElement
    await user.type(screen.getByLabelText('Topic'), 'home/#')
    expect(send.disabled).toBe(true)
    await user.type(screen.getByLabelText('Topic'), '{Backspace}x')
    await user.type(screen.getByPlaceholderText(/Message, e.g/), 'on')
    await user.click(screen.getByText('QoS 2'))
    await user.click(screen.getByRole('switch'))
    await user.click(send)
    await screen.findByText('broker away')
    backend.on('POST api/mqtt/publish', () => ({}))
    await user.click(screen.getByText('Send'))
    await waitFor(() => expect(screen.queryByText('broker away')).toBeNull())
    expect(backend.asked('POST api/mqtt/publish')[1].body).toEqual({ topic: 'home/x', payload: 'on', qos: 2, retain: true })
    await user.click(screen.getByText('Close'))
    expect(screen.queryByText('Send')).toBeNull()
  })

  it('watches a filter, remembers it, and stops', async () => {
    backend.on('POST api/mqtt/watch', ({ body }) => ((page.filter = body.filter), {}))
    render(<Mqtt />)
    const input = screen.getByLabelText('Watch topics')
    await waitFor(() => expect((input as HTMLInputElement).disabled).toBe(false))
    await user.clear(input)
    await user.type(input, 'home/#{Enter}')
    await screen.findByText('Watching')
    expect(localStorage.getItem('ergo.mqtt.filter')).toBe('home/#')
    await user.click(screen.getByText('Stop'))
    await screen.findByText('Watch')
    backend.on('POST api/mqtt/watch', () => refuse(422, 'not a topic filter'))
    await user.click(screen.getByText('Watch'))
    await screen.findByText('not a topic filter')
  })

  it.each([
    [{ configured: false, connected: false, broker: null, error: null }, /No MQTT broker is set up/],
    [{ configured: true, connected: false, broker: 'x:1', error: 'refused' }, /refused/],
  ])('says how the connection is', async (status, text) => {
    page.status = status
    render(<Mqtt />)
    await screen.findByText(text)
  })
})
