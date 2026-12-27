import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { Backend, detail, graph, refuse, workflow } from '../test/backend.ts'
import { Workflows } from './Workflows.tsx'

let backend: Backend
beforeEach(() => {
  backend = new Backend()
})

const live = { active_version: 1, dirty: false }
const card = async (name: string) => within((await screen.findByRole('heading', { name })).closest('article')!)

describe('the list', () => {
  it('says what each workflow does and how it is doing', async () => {
    backend.on('GET api/workflows', () => [
      workflow({ name: 'Draft' }),
      workflow({ id: 'w2', name: 'On', ...live, last_run: { id: 'r', status: 'failed', started_at: new Date().toISOString() } }),
      workflow({ id: 'w3', name: 'Changed', active_version: 1 }),
      workflow({ id: 'w4', name: 'Resting', ...live, enabled: false, draft: graph() }),
    ])
    render(<Workflows />)
    expect((await card('Draft')).getByText('Not live yet')).toBeTruthy()
    expect((await card('Draft')).getByText('Never run')).toBeTruthy()
    expect((await card('On')).getByText('Live')).toBeTruthy()
    expect((await card('On')).getByText(/Failed 0 s ago/)).toBeTruthy()
    expect((await card('Changed')).getByText('Unsaved changes')).toBeTruthy()
    expect((await card('Resting')).getByText('Off')).toBeTruthy()
    // Only what isn't running at home can be deleted.
    expect((await card('On')).queryByLabelText('Delete On')).toBeNull()
  })

  it('shows workflows that were made without settings', async () => {
    const draft = graph([['n1', 'trigger.state'], ['n2', 'flow.if']])
    for (const n of draft.nodes) n.config = null as never
    backend.on('GET api/workflows', () => [workflow({ draft })])
    render(<Workflows />)
    await card('Hall')
  })

  it('recovers from a lost connection, and the message goes away', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    backend.down('GET api/workflows')
    render(<Workflows />)
    await screen.findByText('Failed to fetch')
    backend.on('GET api/workflows', () => [workflow()])
    await act(() => vi.advanceTimersByTimeAsync(8000))
    await card('Hall')
    expect(screen.queryByText('Failed to fetch')).toBeNull()
  })
})

describe('making and changing workflows', () => {
  it('creates one and opens it', async () => {
    backend.on('POST api/workflows', ({ body }) => ({ workflow: workflow({ id: 'new', ...body }), issues: [] }))
    render(<Workflows />)
    await userEvent.click(await screen.findByText('New workflow'))
    await userEvent.type(screen.getByLabelText('What should it be called?'), ' Heater {Enter}')
    await waitFor(() => expect(window.location.hash).toBe('#/w/new'))
    expect(backend.asked('POST api/workflows')[0].body.name).toBe('Heater')
  })

  it('gives up on creating with Escape or Cancel', async () => {
    render(<Workflows />)
    await userEvent.click(await screen.findByText('New workflow'))
    await userEvent.keyboard('{Escape}')
    await userEvent.click(await screen.findByText('New workflow'))
    await userEvent.click(screen.getByText('Cancel'))
    await screen.findByText('New workflow')
  })

  it('says so when creating fails', async () => {
    backend.on('POST api/workflows', () => refuse(500, 'disk full'))
    render(<Workflows />)
    await userEvent.click(await screen.findByText('New workflow'))
    await userEvent.type(screen.getByLabelText('What should it be called?'), 'x{Enter}')
    await screen.findByText('disk full')
  })

  it('turns one on and off, and back when that fails', async () => {
    let enabled = true
    backend.on('GET api/workflows', () => [workflow({ ...live, enabled })])
    backend.on('POST api/workflows/w1/disable', () => ((enabled = false), {}))
    backend.on('POST api/workflows/w1/enable', () => refuse(500, 'database is locked'))
    render(<Workflows />)
    await userEvent.click(await screen.findByRole('switch'))
    await (await card('Hall')).findByText('Off')
    await userEvent.click(screen.getByRole('switch'))
    await screen.findByText('database is locked')
    await waitFor(() => expect(screen.getByRole('switch').getAttribute('aria-checked')).toBe('false'))
  })

  it('duplicates, or says why not', async () => {
    backend.on('GET api/workflows', () => [workflow()])
    backend.on('POST api/workflows/w1/duplicate', () => ({ workflow: workflow({ name: 'Hall (copy)' }) }))
    render(<Workflows />)
    await userEvent.click(await screen.findByLabelText('Duplicate Hall'))
    await screen.findByText(/Made “Hall \(copy\)”/)
    backend.on('POST api/workflows/w1/duplicate', () => refuse(404, 'not found'))
    await userEvent.click(screen.getByLabelText('Duplicate Hall'))
    await screen.findByText('not found')
  })

  it('deletes only after asking', async () => {
    backend.on('GET api/workflows', () => [workflow()])
    backend.on('DELETE api/workflows/w1', () => refuse(409, 'turn it off first'))
    render(<Workflows />)
    await userEvent.click(await screen.findByLabelText('Delete Hall'))
    await userEvent.keyboard('{Escape}')
    expect(screen.queryByRole('alertdialog')).toBeNull()
    expect(backend.asked('DELETE api/workflows/w1')).toHaveLength(0)
    await userEvent.click(screen.getByLabelText('Delete Hall'))
    // Enter must not be what deletes it.
    expect(document.activeElement?.textContent).toBe('Cancel')
    await userEvent.click(screen.getByText('Delete workflow'))
    await screen.findByText('turn it off first')
  })
})

describe('running one by hand', () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    backend.on('GET api/workflows', () => [workflow({ ...live, manual_trigger: 'n1' })])
    backend.on('POST api/workflows/w1/run', () => ({ outcome: 'started', run_id: 'r1' }))
  })
  const start = async () => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
    render(<Workflows />)
    await user.click(await screen.findByText('Run now'))
    await user.click(screen.getByText('Yes, run it'))
  }

  it('shows how it went, for a while', async () => {
    const answers = [detail({ status: 'running' }), detail()]
    backend.on('GET api/runs/r1', () => answers.shift() ?? detail())
    await start()
    expect(backend.asked('POST api/workflows/w1/run')[0].body).toEqual({ node: 'n1' })
    await screen.findByText('Done! It ran just now.')
    await act(() => vi.advanceTimersByTimeAsync(5000))
    expect(screen.queryByText('Done! It ran just now.')).toBeNull()
  })

  it.each([
    ['a failure', () => detail({ status: 'failed', error: 'boom' }), 'Failed: boom'],
    ['a failure without words', () => detail({ status: 'failed' }), 'Failed: unknown error'],
    ['a lost connection', () => refuse(502, 'gone'), 'gone'],
  ])('shows %s', async (_, answer, text) => {
    backend.on('GET api/runs/r1', answer)
    await start()
    await screen.findByText(text)
  })

  it('shows why it was skipped', async () => {
    backend.on('POST api/workflows/w1/run', () => ({ outcome: 'skipped', run_id: 'r1', reason: 'already running' }))
    await start()
    await screen.findByText('Skipped: already running')
  })

  // A Delay step can take hours; that is not a failure.
  it('does not call a run that takes long a failure', async () => {
    backend.on('GET api/runs/r1', () => detail({ status: 'running' }))
    await start()
    await act(() => vi.advanceTimersByTimeAsync(32_000))
    expect(screen.queryByText(/Failed/)).toBeNull()
    await screen.findByText(/still running/i)
  })
})

describe('files', () => {
  const file = (over = {}) => ({ format: 'ergo.workflows', exported_at: '2026-12-01T00:00:00Z', workflows: [{ name: 'Hall', ...over }] })
  const upload = (text: string) =>
    fireEvent.change(document.querySelector('input[type=file]')!, { target: { files: [new File([text], 'x.json')] } })

  it('imports, and says which secrets are missing', async () => {
    const created = [{ id: 'a', name: 'Hall (imported)', missing_secrets: 0 }]
    backend.on('POST api/import', () => ({ created }))
    render(<Workflows />)
    upload('{}')
    await screen.findByText('Imported “Hall (imported)”. Check its steps, then go live.')
    created[0].missing_secrets = 1
    upload('{}')
    await screen.findByText(/One step needs its password/)
    created.push({ id: 'b', name: 'B', missing_secrets: 2 })
    upload('{}')
    await screen.findByText(/Imported 2 workflows.*3 steps need/)
  })

  it('refuses what is not an export', async () => {
    render(<Workflows />)
    upload('not json')
    await screen.findByText("x.json isn't a JSON file.")
    backend.on('POST api/import', () => refuse(422, "this isn't an ergo export"))
    upload('{}')
    await screen.findByText("this isn't an ergo export")
  })

  it('exports, asking first when there are secrets', async () => {
    const saved = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
    backend.on('GET api/workflows', () => [workflow()])
    backend.on('GET api/export', () => file())
    render(<Workflows />)
    await card('Hall')
    await userEvent.click(screen.getByText('Export all'))
    await waitFor(() => expect(saved).toHaveBeenCalledTimes(1))

    backend.on('GET api/export', () => file({ secrets_removed: ['n1'] }))
    await userEvent.click(screen.getByText('Export all'))
    await screen.findByText(/One step has a password/)
    expect(saved).toHaveBeenCalledTimes(1)
    await userEvent.click(screen.getByText('Leave them out'))
    expect(saved).toHaveBeenCalledTimes(2)
    await userEvent.click(screen.getByText('Export all'))
    await userEvent.click(await screen.findByText('Include them'))
    await waitFor(() => expect(saved).toHaveBeenCalledTimes(3))
    expect(backend.asked('GET api/export').at(-1)!.query.get('include_secrets')).toBe('true')

    await userEvent.click(screen.getByText('Export all'))
    await userEvent.click(await screen.findByText('Cancel'))
    backend.on('GET api/export', () => refuse(500, 'no export today'))
    await userEvent.click(screen.getByText('Export all'))
    await screen.findByText('no export today')
  })
})
