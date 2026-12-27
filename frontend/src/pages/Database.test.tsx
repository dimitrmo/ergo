import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, it } from 'vitest'
import type { DbPage } from '../api.ts'
import { Backend, later, refuse } from '../test/backend.ts'
import { Database } from './Database.tsx'

let backend: Backend
const page = (table: string, over: Partial<DbPage> = {}): DbPage => ({
  table, columns: ['id', 'value'], rows: [[1, `${table} row`]], total: 1, offset: 0, limit: 50, ...over,
})

beforeEach(() => {
  backend = new Backend()
  const table = (name: string) => ({ name, rows: 1, columns: [{ name: 'id', type: 'TEXT', pk: true }] })
  backend.on('GET api/db/tables', () => ({ path: '/data/ergo.db', retention: { days: 1, max_runs: 1000 }, tables: ['runs', 'workflows', 'odd'].map(table) }))
  for (const t of ['runs', 'workflows', 'odd']) backend.on(`GET api/db/tables/${t}`, () => page(t))
})
const pick = async (name: string) => userEvent.click(await within(await screen.findByLabelText('Tables')).findByText(name))

it('starts with the workflows and shows any table', async () => {
  render(<Database />)
  await screen.findByText('workflows row')
  await pick('runs')
  await screen.findByText('runs row')
  expect(screen.getByText(/Kept for 1 day, at most/)).toBeTruthy()
  expect(screen.getAllByText('1 columns')).toHaveLength(1)
})

it('turns pages', async () => {
  backend.on('GET api/db/tables/workflows', ({ query }) => {
    const [offset, limit] = [Number(query.get('offset')), Number(query.get('limit'))]
    const rows = Array.from({ length: Math.min(limit, 120 - offset) }, (_, i) => [offset + i, 'x'])
    return page('workflows', { rows, offset, limit, total: 120 })
  })
  render(<Database />)
  await screen.findByText('1–50 of 120')
  await userEvent.click(screen.getByText('Next'))
  await screen.findByText('51–100 of 120')
  await userEvent.click(screen.getByText('Last'))
  await screen.findByText('101–120 of 120')
  expect((screen.getByText('Next') as HTMLButtonElement).disabled).toBe(true)
  await userEvent.click(screen.getByText('Previous'))
  await screen.findByText('51–100 of 120')
  await userEvent.click(screen.getByText('First'))
  await screen.findByText('1–50 of 120')
  await userEvent.selectOptions(screen.getByRole('combobox'), '25')
  await screen.findByText('Page 1 of 5')
})

it('opens a row with every kind of value', async () => {
  const rows = [[null, `{"a":${'1'.repeat(200)}}`], [2.5, '{not json']]
  backend.on('GET api/db/tables/workflows', () => page('workflows', { rows, total: 2 }))
  render(<Database />)
  await userEvent.click(await screen.findByText('null'))
  await screen.findByText('Row 1')
  expect(document.querySelector('pre.json')!.textContent).toContain('"a"')
  await userEvent.keyboard('{Escape}')
  expect(screen.queryByText('Row 1')).toBeNull()
  await userEvent.click(screen.getByText('2.5'))
  await userEvent.click(screen.getByLabelText('Close'))
  expect(screen.queryByText('Row 2')).toBeNull()
})

it('a slow answer for one table never shows under another', async () => {
  const slow = later<DbPage>()
  backend.on('GET api/db/tables/runs', () => slow.promise)
  render(<Database />)
  await screen.findByText('workflows row')
  await pick('runs')
  await pick('odd')
  await screen.findByText('odd row')
  slow.resolve(page('runs'))
  await new Promise((r) => setTimeout(r, 20))
  expect(screen.queryByText('runs row')).toBeNull()
  expect(screen.getByText('odd row')).toBeTruthy()
})

it('says what went wrong, and refreshes', async () => {
  backend.on('GET api/db/tables/workflows', () => refuse(500, 'malformed'))
  render(<Database />)
  await screen.findByText('malformed')
  backend.on('GET api/db/tables/workflows', () => page('workflows', { rows: [], total: 0 }))
  await userEvent.click(screen.getByText('Refresh'))
  await screen.findByText('No rows yet.')
  await waitFor(() => expect(screen.queryByText('malformed')).toBeNull())
  backend.down('GET api/db/tables')
  await userEvent.click(screen.getByText('Refresh'))
  await screen.findByText('Failed to fetch')
})
