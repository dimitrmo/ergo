import { act, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import App from './App.tsx'
import { Status } from './pages/Status.tsx'
import { Backend, graph, later, ready, workflow } from './test/backend.ts'

let backend: Backend
beforeEach(() => {
  backend = new Backend()
})
const go = (hash: string) =>
  act(async () => {
    window.location.hash = hash
    window.dispatchEvent(new HashChangeEvent('hashchange'))
  })

describe('getting around', () => {
  it('every address leads to its page', async () => {
    backend.on('GET api/workflows/w1', () => ({ workflow: workflow(), issues: [] }))
    render(<App />)
    await screen.findByText('Your workflows')
    await go('#/data')
    await screen.findByText('Read-only')
    await go('#/status')
    await screen.findByText(/Connected to 2026.12.0/)
    await go('#/mqtt')
    await screen.findByLabelText('Watch topics')
    await go('#/w/w1')
    expect(((await screen.findByLabelText('Workflow name')) as HTMLInputElement).value).toBe('Hall')
    await go('#/nowhere/<script>')
    await screen.findByText('Your workflows')
  })

  it('the MQTT page waits until it is known whether MQTT is on', async () => {
    const slow = later<unknown>()
    backend.on('GET ready', () => slow.promise)
    window.location.hash = '#/mqtt'
    render(<App />)
    expect(screen.queryByText('Your workflows')).toBeNull()
    slow.resolve(ready({ mqtt: { enabled: false } }))
    await screen.findByText('Your workflows')
    expect(screen.queryByText('MQTT')).toBeNull()
  })
})

describe('the status bar', () => {
  it('notices when ergo goes away and comes back', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    render(<App />)
    await screen.findByText('MQTT connected')
    // What Home Assistant's proxy says while the add-on is stopped.
    backend.on('GET ready', () => new Response('<html>503</html>', { status: 503 }))
    await act(() => vi.advanceTimersByTimeAsync(5000))
    await screen.findByText(/Can't reach ergo/)
    backend.on('GET ready', () => ready({ ha: { ok: false, error: 'x' }, mqtt: { connected: false } }))
    await act(() => vi.advanceTimersByTimeAsync(5000))
    await screen.findByText('Home Assistant offline')
    await screen.findByText('MQTT offline')
  })
})

it('the status page explains what is wrong', () => {
  const { rerender } = render(<Status ready={null} />)
  screen.getByText(/isn't answering/)
  rerender(<Status ready={ready({ ha: { ok: false, error: null }, mqtt: { connected: false, error: 'refused' } })} />)
  screen.getByText('Disconnected')
  screen.getByText('refused')
  const bad = ready({ mqtt: { enabled: false, error: 'mqtts is not supported' } })
  bad.checks.database = { ok: false, error: 'read-only file system' }
  rerender(<Status ready={bad} />)
  screen.getByText(/Off: mqtts is not supported/)
  screen.getByText('read-only file system')
})

// One page that can't draw must not leave a blank window with no way out.
it('a page that breaks leaves the rest of ergo usable', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => {})
  backend.on('GET api/workflows', () => [workflow({ draft: { ...graph(), nodes: null as never } })])
  render(<App />)
  await screen.findByText(/went wrong/i)
  await waitFor(() => screen.getByText('Home Assistant connected'))
  backend.on('GET api/workflows', () => [workflow()])
  await go('#/status')
  await screen.findByText(/Connected to 2026.12.0/)
  await go('#/')
  await screen.findByText('Hall')
})
