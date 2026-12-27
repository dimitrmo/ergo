import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Graph, Issue, Workflow } from '../api.ts'
import { Backend, detail, graph, later, refuse, run, runNode, workflow } from '../test/backend.ts'
import { Editor } from './Editor.tsx'

let backend: Backend
/** The workflow as ergo has it. */
let stored: Workflow
let issues: Issue[]
let user: ReturnType<typeof userEvent.setup>

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
  stored = workflow()
  issues = []
  const answer = () => ({ workflow: { ...stored }, issues })
  backend = new Backend()
    .on('GET api/workflows/w1', answer)
    .on('PUT api/workflows/w1', ({ body }) => {
      stored = { ...stored, ...body, dirty: true }
      return answer()
    })
    .on('POST api/workflows/w1/activate', () => {
      stored = { ...stored, active_version: 1, enabled: true, dirty: false }
      return answer()
    })
    .on('POST api/workflows/w1/run', () => ({ outcome: 'started', run_id: 'r1' }))
    .on('GET api/runs/r1', () => detail())
})

const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const saves = () => backend.asked('PUT api/workflows/w1')
const nameInput = () => screen.getByLabelText('Workflow name') as HTMLInputElement
const button = (name: string | RegExp) => screen.getByRole('button', { name }) as HTMLButtonElement
const step = (text: string | RegExp) => screen.getByText(text, { selector: '.step-text' })

async function open() {
  const view = render(<Editor id="w1" />)
  await waitFor(() => expect(nameInput().value).toBe(stored.name))
  await waitFor(() => expect(screen.queryByText('Loading workflow…')).toBeNull())
  await tick(300)
  return view
}
async function openStep(text: string | RegExp) {
  fireEvent.click(step(text))
  await tick(150)
}

describe('opening', () => {
  it('shows the steps, their problems and how live it is', async () => {
    issues = [{ severity: 'error', node: 'n2', message: 'Message is required' }, { severity: 'warning', message: 'x' }]
    await open()
    expect(step('You start it by hand')).toBeTruthy()
    expect(step('Write “hi”')).toBeTruthy()
    expect(screen.getByText('Not live yet')).toBeTruthy()
    expect(screen.getByText('1 thing to finish')).toBeTruthy()
    expect(button('Go live').disabled).toBe(true)
    await openStep('Write “hi”')
    expect(screen.getByText('To finish this step: message is required.')).toBeTruthy()
  })

  it('says when the workflow is gone', async () => {
    backend.on('GET api/workflows/w1', () => refuse(404, 'not found'))
    render(<Editor id="w1" />)
    await screen.findByText('This workflow is gone')
  })

  it('says when ergo cannot be reached', async () => {
    backend.down('GET api/workflows/w1')
    render(<Editor id="w1" />)
    await screen.findByText('Failed to fetch')
  })

  it('an empty workflow starts with choosing a trigger', async () => {
    stored = workflow({ draft: graph() })
    await open()
    await user.click(await screen.findByText('State change'))
    await tick(600)
    expect(stored.draft.nodes.map((n) => n.type)).toEqual(['trigger.state'])
    expect(screen.getByText('What should ergo watch?')).toBeTruthy()
  })
})

describe('saving', () => {
  it('saves by itself after a change, once', async () => {
    await open()
    expect(saves()).toHaveLength(0)
    await user.type(nameInput(), ' light')
    await tick(600)
    expect(stored.name).toBe('Hall light')
    await tick(5000)
    expect(saves()).toHaveLength(1)
  })

  it('leaving right after a change does not lose it', async () => {
    const view = await open()
    fireEvent.change(nameInput(), { target: { value: 'Changed' } })
    view.unmount()
    await tick(100)
    expect(stored.name).toBe('Changed')
  })

  it('an older draft never overtakes a newer one', async () => {
    const save = (backend as any).routes.get('PUT api/workflows/w1')
    const slow = later<unknown>()
    backend.on('PUT api/workflows/w1', (call) => slow.promise.then(() => save(call)))
    await open()
    fireEvent.change(nameInput(), { target: { value: 'One' } })
    await tick(600)
    fireEvent.change(nameInput(), { target: { value: 'Two' } })
    await tick(600)
    expect(saves().map((c) => c.body.name)).toEqual(['One'])
    slow.resolve(null)
    await tick(100)
    expect(saves().map((c) => c.body.name)).toEqual(['One', 'Two'])
    expect(stored.name).toBe('Two')
  })

  it('leaving without a change saves nothing', async () => {
    const view = await open()
    view.unmount()
    await tick(1000)
    expect(saves()).toHaveLength(0)
  })

  it('tries again by itself after a failure', async () => {
    const save = (backend as any).routes.get('PUT api/workflows/w1')
    backend.down('PUT api/workflows/w1')
    await open()
    fireEvent.change(nameInput(), { target: { value: 'Changed' } })
    await tick(600)
    expect(screen.getByText("Couldn't save")).toBeTruthy()
    backend.on('PUT api/workflows/w1', save)
    await tick(10_000)
    expect(stored.name).toBe('Changed')
    expect(screen.queryByText("Couldn't save")).toBeNull()
  })

  // Going live with, or trying, something else than what is on screen would
  // be worse than an error.
  it.each(['Go live', 'Try it', 'Duplicate workflow', 'Export workflow'])('%s stops when the changes cannot be saved', async (action) => {
    backend.on('PUT api/workflows/w1', () => refuse(500, 'disk full'))
    await open()
    fireEvent.change(nameInput(), { target: { value: 'Changed' } })
    await user.click(button(action))
    await tick(500)
    expect(backend.calls.filter((c) => c.method === 'POST' || c.path === 'api/export')).toEqual([])
    expect(screen.getByText('disk full')).toBeTruthy()
  })
})

describe('building', () => {
  it('adds a step after another, connected to it', async () => {
    await open()
    await user.click(button('Add step'))
    await user.click(within(screen.getByText('What should happen next?').closest('.chooser')! as HTMLElement).getByText('If'))
    await tick(600)
    expect(stored.draft.nodes[2]).toMatchObject({ id: 'n3', type: 'flow.if', position: { x: 740, y: 0 } })
    expect(stored.draft.edges[1]).toEqual({ from: 'n2', fromPort: 'out', to: 'n3' })
    // Its "no" exit starts a row lower.
    await user.click(screen.getAllByText(/Add for “no”/)[0])
    await user.click(screen.getByText('Delay'))
    await tick(600)
    expect(stored.draft.nodes[3]).toMatchObject({ type: 'flow.delay', config: { amount: 5 } })
    expect(stored.draft.nodes[3].position.y).toBeGreaterThan(0)
    expect(stored.draft.edges[2]).toEqual({ from: 'n3', fromPort: 'false', to: 'n4' })
  })

  it('another trigger starts the same steps', async () => {
    await open()
    await user.click(button('Another trigger'))
    await user.click(screen.getByText('Schedule'))
    await tick(600)
    expect(stored.draft.edges).toContainEqual({ from: 'n3', fromPort: 'out', to: 'n2' })
  })

  it('the chooser closes without adding anything', async () => {
    await open()
    await user.click(screen.getByLabelText('Add a step after this'))
    await user.keyboard('{Escape}')
    expect(screen.queryByText('What should happen next?')).toBeNull()
    await user.click(screen.getByLabelText('Add a step after this'))
    await user.click(screen.getByLabelText('Close'))
    await tick(600)
    expect(saves()).toHaveLength(0)
  })

  it('edits and removes a step', async () => {
    await open()
    await openStep('Write “hi”')
    fireEvent.change(document.querySelector('.drawer textarea')!, { target: { value: 'bye' } })
    await tick(600)
    expect(stored.draft.nodes[1].config.template).toBe('bye')
    await user.click(button('Remove'))
    await tick(600)
    expect(stored.draft).toMatchObject({ nodes: [{ id: 'n1' }], edges: [] })
    expect(document.querySelector('.drawer')).toBeNull()
  })

  it('offers what the steps before give, also through an If', async () => {
    stored.draft = graph(
      [['a', 'trigger.state', { entity_id: 'light.hall' }], ['b', 'flow.if'], ['c', 'text.compose']],
      [['a', 'b'], ['b', 'c', 'true']],
    )
    await open()
    await openStep('Choose the message')
    expect(screen.getByText('+ To')).toBeTruthy()
    await user.click(screen.getByText('+ Entity name'))
    await tick(600)
    expect(stored.draft.nodes[2].config.template).toBe('{{ input.to_state.attributes.friendly_name }}')
  })

  it('steps of a type this ergo does not know still show', async () => {
    stored.draft = graph([['a', 'trigger.manual'], ['b', 'x.from-the-future', { a: 1 }]], [['a', 'b']])
    await open()
    await openStep('x.from-the-future')
    expect(button('Remove')).toBeTruthy()
  })
})

describe('going live', () => {
  it('goes live, and turns off and on', async () => {
    backend.on('POST api/workflows/w1/disable', () => ({ workflow: (stored = { ...stored, enabled: false }), issues }))
    await open()
    await user.click(button('Go live'))
    await screen.findByText("It's live!")
    expect(button('Update live').disabled).toBe(true)
    expect(button('Delete workflow').disabled).toBe(true)
    await user.click(screen.getByRole('switch'))
    await screen.findByText('Off', { selector: '.pill' })
    backend.on('POST api/workflows/w1/enable', () => refuse(500, 'database is locked'))
    await user.click(screen.getByRole('switch'))
    await screen.findByText('database is locked')
    await tick(5000)
    expect(document.querySelector('.toast')).toBeNull()
  })

  it('shows what is still missing', async () => {
    backend.on('POST api/workflows/w1/activate', () => refuse(422, 'fix the problems', [{ severity: 'error', node: 'n2', message: 'nope' }]))
    await open()
    await user.click(button('Go live'))
    await screen.findByText('fix the problems')
    expect(screen.getByText('1 thing to finish')).toBeTruthy()
  })
})

describe('trying it', () => {
  it('runs what is on screen and shows each result', async () => {
    const nodes = [
      runNode({ output: { simulated: true } }),
      runNode({ seq: 1, node_id: 'n2', node_type: 'text.compose', output: { text: 'hi' }, logs: ['wrote it'], duration_ms: 7 }),
    ]
    const answers = [detail({ status: 'running' }), detail({}, nodes)]
    backend.on('GET api/runs/r1', () => answers.shift() ?? detail({}, nodes))
    await open()
    fireEvent.change(nameInput(), { target: { value: 'New' } })
    await user.click(button('Try it'))
    expect(stored.name).toBe('New')
    expect(button('Running…').disabled).toBe(true)
    await tick(1500)
    await screen.findByText('It worked!')
    expect(screen.getByText('Every step finished in 12 ms.')).toBeTruthy()
    expect(screen.getByText('Started (test)')).toBeTruthy()

    // The step's results, one tab each; edited, they are marked as old.
    await openStep('Write “hi”')
    for (const [tab, text] of [['Input', '{ 0 }'], ['Logs', 'wrote it'], ['Attempts', 'Attempt 1'], ['Config', '{ 0 }'], ['Output', '"hi"']]) {
      await user.click(screen.getByRole('tab', { name: tab }))
      expect(screen.getByText(text)).toBeTruthy()
    }
    fireEvent.change(document.querySelector('.drawer textarea')!, { target: { value: 'new' } })
    await screen.findByText('Before your edits')
    expect(screen.getByText('Edited since this run')).toBeTruthy()
  })

  it('shows a failed step and its error', async () => {
    const error = { kind: 'http_status' as const, message: '503', details: { url: 'x' } }
    backend.on('GET api/runs/r1', () => detail({ status: 'failed', error: 'step n2 failed' }, [runNode({ node_id: 'n2', node_type: 'text.compose', error, attempts: [{ started_at: '2026-12-01T10:00:00Z', duration_ms: 1, error }] })]))
    await open()
    await user.click(button('Try it'))
    await tick(500)
    await screen.findByText("That didn't work")
    expect(screen.getByText('Not this run’s trigger')).toBeTruthy()
    await openStep('Write “hi”')
    expect(screen.getByText('HTTP error:')).toBeTruthy()
  })

  it.each<[string, () => unknown, string]>([
    ['it is skipped', () => ({ outcome: 'skipped', run_id: 'r1', reason: 'already running' }), 'already running'],
    ['it is refused', () => refuse(422, 'no trigger', [{ severity: 'error', message: 'x' }]), 'no trigger'],
  ])('says so when %s', async (_, answer, text) => {
    backend.on('POST api/workflows/w1/run', answer)
    await open()
    await user.click(button('Try it'))
    await screen.findByText(text)
    expect(button('Try it').disabled).toBe(false)
  })

  it('Ctrl+Enter runs it, but only once at a time', async () => {
    const slow = later<unknown>()
    backend.on('POST api/workflows/w1/run', () => slow.promise)
    await open()
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true })
    await tick(50)
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true })
    await tick(50)
    slow.resolve({ outcome: 'started', run_id: 'r1' })
    await tick(600)
    expect(backend.asked('POST api/workflows/w1/run')).toHaveLength(1)
  })
})

describe('history', () => {
  it('lists runs with why they started, and shows the one picked', async () => {
    const list = [
      run({ id: 'r1', trigger: { kind: 'state', entity_id: 'light.hall', to: 'on' } }),
      run({ id: 'r2', status: 'failed', error: 'boom', trigger: { kind: 'cron', id: 'morning' } }),
      run({ id: 'r3', version: 0 }),
      run({ id: 'r4', status: 'skipped' }),
    ]
    backend.on('GET api/runs', () => list)
    backend.on('GET api/runs/r2', () => detail({ id: 'r2', status: 'failed' }, [runNode()]))
    await open()
    await user.click(button('History'))
    for (const text of ['light.hall turned on', 'Scheduled (morning)', 'You pressed Try it', 'Started by hand', 'boom']) expect(screen.getByText(text)).toBeTruthy()
    await user.click(screen.getByText('Scheduled (morning)'))
    await screen.findByText('Not reached in this run')
    // An older run that was picked stays, though newer ones come in.
    backend.on('GET api/runs/r5', () => detail({ id: 'r5' }))
    list.unshift(run({ id: 'r5' }))
    await tick(4100)
    expect(backend.asked('GET api/runs/r5')).toHaveLength(0)
    backend.on('GET api/runs/r3', () => refuse(404, 'that run is gone'))
    await user.click(screen.getByText('You pressed Try it'))
    await screen.findByText('that run is gone')
    await user.click(screen.getByLabelText('Close'))
    expect(document.querySelector('.drawer')).toBeNull()
  })

  it('new runs from real triggers appear by themselves', async () => {
    await open()
    await user.click(button('History'))
    expect(screen.getByText(/Nothing yet/)).toBeTruthy()
    backend.on('GET api/runs', () => [run()])
    backend.on('GET api/runs/r1', () => detail({}, [runNode()]))
    await tick(4100)
    await screen.findByText('Started')
  })
})

describe('copying and deleting', () => {
  it('opens the copy', async () => {
    backend.on('POST api/workflows/w1/duplicate', () => ({ workflow: workflow({ id: 'w2' }) }))
    await open()
    await user.click(button('Duplicate workflow'))
    await waitFor(() => expect(window.location.hash).toBe('#/w/w2'))
  })

  it('exports', async () => {
    const saved = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
    backend.on('GET api/export', () => ({ exported_at: '2026-12-01', workflows: [{ name: 'Hall', draft: stored.draft }] }))
    await open()
    await user.click(button('Export workflow'))
    await waitFor(() => expect(saved).toHaveBeenCalled())
    backend.on('GET api/export', () => refuse(500, 'not today'))
    await user.click(button('Export workflow'))
    await screen.findByText('not today')
  })

  it('deletes after asking', async () => {
    backend.on('DELETE api/workflows/w1', () => refuse(409, 'turn it off first'))
    await open()
    await user.click(button('Delete workflow'))
    await user.click(screen.getByText('Cancel'))
    await user.click(button('Delete workflow'))
    await user.click(within(screen.getByRole('alertdialog')).getByText('Delete workflow'))
    await screen.findByText('turn it off first')
    backend.on('DELETE api/workflows/w1', () => ({}))
    window.location.hash = '#/w/w1'
    await user.click(button('Delete workflow'))
    await user.click(within(screen.getByRole('alertdialog')).getByText('Delete workflow'))
    await waitFor(() => expect(window.location.hash).toBe('#/'))
  })
})

// The editor needs the step types; one failed request must not leave it
// without them until the page is reloaded.
it('gets the step types after a first failure', async () => {
  vi.resetModules()
  const { Editor: Fresh } = await import('./Editor.tsx')
  backend.down('GET api/nodes')
  stored = workflow({ draft: { ...graph() } as Graph })
  render(<Fresh id="w1" />)
  await tick(500)
  expect(screen.queryByText('How should this workflow start?')).toBeNull()
  backend.on('GET api/nodes', () => [{ type: 'trigger.manual', kind: 'trigger', title: 'By hand', description: '', fields: [], ports: ['out'], input: {}, output: {} }])
  await tick(10_000)
  await screen.findByText('How should this workflow start?')
})
