import { act, fireEvent, render, screen } from '@testing-library/react'
import { ReactFlowProvider } from '@xyflow/react'
import userEvent from '@testing-library/user-event'
import { expect, it, vi } from 'vitest'
import type { RunNode } from '../api.ts'
import { runNode, schemas } from '../test/backend.ts'
import { FlowNode } from './FlowNode.tsx'
import { HighlightedTextarea } from './highlight.tsx'
import { JsonTree } from './JsonTree.tsx'
import { EditorContext } from './model.ts'

// The colours sit behind the text being typed: one character more or less and
// the two no longer line up.
it('colouring never changes the text', () => {
  const pieces = ['{{', '}}', '{%', '%}', '{#', '#}', '"', "'", '\\', '|', ' upper', 'if ', 'x', '1.5', '-', ':', '[', ']', '{', '}', ',', 'true', 'nul', 'é💡', '\n', ' ', 'e+']
  // The same "random" texts every time.
  let seed = 42
  const next = (n: number) => (seed = (seed * 1103515245 + 12345) % 2147483648) % n
  const { rerender, container } = render(<HighlightedTextarea value="" readOnly />)
  for (let i = 0; i < 400; i++) {
    const text = Array.from({ length: next(14) }, () => pieces[next(pieces.length)]).join('')
    rerender(<HighlightedTextarea value={text} lang={i % 2 ? 'json' : 'text'} readOnly />)
    expect(container.querySelector('pre')!.textContent).toBe(`${text}\n `)
  }
  fireEvent.scroll(container.querySelector('textarea')!)
})

it('the data tree opens, closes and copies paths', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime, writeToClipboard: false })
  const copied = vi.fn<(text: string) => Promise<void>>(async () => {})
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copied } })
  const { rerender } = render(<JsonTree value={{ items: [{ title: 'A', "it's": null }], n: 1.5, ok: true, none: {} }} />)
  expect(screen.queryByText('"A"')).toBeNull()
  await user.click(screen.getAllByLabelText('Expand')[0])
  await user.click(screen.getByText('title'))
  expect(copied).toHaveBeenLastCalledWith('$.items[0].title')
  await user.click(screen.getByText("it's"))
  await screen.findByText("Copied $.items[0]['it\\'s']")
  // Inside Home Assistant's frame the clipboard can be off limits.
  copied.mockRejectedValue(new Error('blocked'))
  const old = vi.fn(() => true)
  Object.assign(document, { execCommand: old })
  await user.click(screen.getByText('n'))
  await act(() => vi.advanceTimersByTimeAsync(2000))
  expect(old).toHaveBeenCalledWith('copy')
  expect(screen.queryByText(/^Copied/)).toBeNull()
  await user.click(screen.getAllByLabelText('Collapse')[0])
  expect(screen.getByText('{ 4 }')).toBeTruthy()

  rerender(<JsonTree value={undefined} />)
  expect(screen.getByText('Nothing')).toBeTruthy()
  rerender(<JsonTree value={{ truncated: true, size: 300000, preview: '…' }} />)
  expect(screen.getByText(/Cut to 256 KB/)).toBeTruthy()
})

it.each<[string, Partial<RunNode>, string]>([
  ['trigger.manual', {}, 'Started'],
  ['mqtt.publish', { duration_ms: 3 }, 'Sent · 3 ms'],
  ['ha.action', {}, 'Done · 5 ms'],
  ['ha.notify', {}, 'Sent · 5 ms'],
  ['push.send', { output: { sent: ['a'] } }, 'Sent to 1 browser'],
  ['push.send', { output: null }, 'Sent to 0 browsers'],
  ['flow.if', { port: 'true' }, 'Yes, it holds'],
  ['flow.if', { port: 'false' }, 'No, it doesn’t'],
  ['flow.delay', { duration_ms: 1500 }, 'Waited 1.5 s'],
  ['flow.delay', { duration_ms: 90_000 }, 'Waited 1 min 30 s'],
  ['flow.delay', { duration_ms: 3_660_000 }, 'Waited 1 h 1 min'],
  ['flow.wait', { duration_ms: 60_000 }, 'Reached after 1 min'],
  ['flow.wait', { port: 'timeout' }, 'Gave up after 0 s'],
  ['http.request', { output: { status: 201 } }, '201 · 5 ms'],
  ['http.download', { output: { status: 200, size: 2048 } }, '200 · 2.0 KB · 5 ms'],
  ['http.download', { output: { status: 200, size: 5 * 1024 * 1024 } }, '200 · 5.0 MB · 5 ms'],
  ['data.filter', { output: { count: 2 } }, 'Kept 2 · 5 ms'],
  ['text.compose', {}, 'Done · 5 ms'],
  ['text.compose', { error: { kind: 'other', message: 'boom' } }, 'boom'],
])('%s %j shows "%s" on the canvas', (type, result, text) => {
  const added = vi.fn()
  const context = {
    schemas: new Map(schemas.map((s) => [s.type, s])), entities: [], results: new Map([['n1', runNode(result)]]), runKey: 'r', runShown: true, stale: new Set<string>(), issues: new Map(), connected: new Set<string>(), onAddAfter: added,
  }
  const props = { id: 'n1', data: { nodeType: type, config: {} }, selected: false } as unknown as Parameters<typeof FlowNode>[0]
  render(
    <ReactFlowProvider>
      <EditorContext.Provider value={context}>
        <FlowNode {...props} />
      </EditorContext.Provider>
    </ReactFlowProvider>,
  )
  expect(document.querySelector('.step-result')!.textContent).toBe(text)
  fireEvent.click(screen.getAllByLabelText(/^Add a step/).at(-1)!)
  expect(added).toHaveBeenCalledWith('n1', context.schemas.get(type)!.ports.at(-1))
})
