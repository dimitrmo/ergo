import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ago, ApiError, api, clock, downloadExport, emptyGraph, type ExportFile, runDuration } from './api.ts'
import { Backend, ready, refuse, run } from './test/backend.ts'

let backend: Backend
beforeEach(() => {
  backend = new Backend()
})

describe('calls', () => {
  it('sends JSON and gives back what ergo answers', async () => {
    backend.on('POST api/workflows', ({ body }) => ({ workflow: { id: 'w1', ...body }, issues: [] }))
    expect((await api.createWorkflow('Hall', emptyGraph())).workflow.name).toBe('Hall')
  })

  it('turns refusals into errors with their issues', async () => {
    backend.on('POST api/workflows/w1/activate', () => refuse(422, 'not finished', [{ severity: 'error', message: 'x' }]))
    const e = await api.activate('w1').catch((e) => e)
    expect(e).toBeInstanceOf(ApiError)
    expect(e).toMatchObject({ status: 422, message: 'not finished', issues: [{ message: 'x' }] })
  })

  it('/ready is data even when degraded, and an error otherwise', async () => {
    backend.on('GET ready', () => new Response(JSON.stringify({ ...ready(), status: 'degraded' }), { status: 503 }))
    expect((await api.ready()).status).toBe('degraded')
    backend.on('GET ready', () => refuse(502))
    await expect(api.ready()).rejects.toThrow('Refused')
  })

  // A proxy in front of ergo answers with its own pages when ergo is away.
  it('pages that are not from ergo are errors with a message', async () => {
    const page = '<html>Bad gateway</html>'
    backend.on('GET api/workflows', () => new Response(page, { status: 502 }))
    const e = await api.workflows().catch((e) => e)
    expect(e.message).toContain('502')
    backend.on('GET api/workflows', () => new Response(page, { status: 200 }))
    await expect(api.workflows()).rejects.toThrow(/ergo/)
    backend.on('GET api/workflows', () => new Response('null', { status: 500 }))
    await expect(api.workflows()).rejects.toBeInstanceOf(ApiError)
  })

  it('every call goes where the backend listens', async () => {
    const paths: [() => Promise<unknown>, string][] = [
      [() => api.workflow('w'), 'GET api/workflows/w'],
      [() => api.saveWorkflow('w', { name: 'x' }), 'PUT api/workflows/w'],
      [() => api.duplicateWorkflow('w'), 'POST api/workflows/w/duplicate'],
      [() => api.deleteWorkflow('w'), 'DELETE api/workflows/w'],
      [() => api.setEnabled('w', true), 'POST api/workflows/w/enable'],
      [() => api.setEnabled('w', false), 'POST api/workflows/w/disable'],
      [() => api.run('w'), 'POST api/workflows/w/run'],
      [() => api.importWorkflows({}), 'POST api/import'],
      [() => api.exportWorkflows(), 'GET api/export'],
      [() => api.runDetail('r'), 'GET api/runs/r'],
      [() => api.haActions(), 'GET api/ha/actions'],
      [() => api.dbTables(), 'GET api/db/tables'],
      [() => api.dbRows('a b'), 'GET api/db/tables/a%20b'],
      [() => api.mqttMessages(3), 'GET api/mqtt/messages'],
      [() => api.mqttClear(), 'DELETE api/mqtt/messages'],
      [() => api.mqttPublish({ topic: 't', payload: '', qos: 0, retain: false }), 'POST api/mqtt/publish'],
      [() => api.mqttWatch('#'), 'POST api/mqtt/watch'],
      [() => api.pushInfo(), 'GET api/push'],
      [() => api.pushSubscribe('x', {}), 'POST api/push/subscriptions'],
      [() => api.pushUnsubscribe('p'), 'DELETE api/push/subscriptions/p'],
      [() => api.pushTest('p'), 'POST api/push/subscriptions/p/test'],
      [() => api.cronPreview('x'), 'POST api/cron/preview'],
    ]
    for (const [call, route] of paths) {
      backend.on(route, () => ({}))
      await call()
      expect(backend.asked(route), route).toHaveLength(1)
    }
    backend.calls = []
    await api.exportWorkflows(['a', 'b'], true)
    await api.runs('w', 5)
    expect(backend.calls.map((c) => c.query.toString())).toEqual(['ids=a%2Cb&include_secrets=true', 'limit=5&workflow=w'])
  })
})

it('saves an export under a readable name', () => {
  const names: string[] = []
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    names.push(this.download)
  })
  const file = { exported_at: '2026-10-01T00:00:00Z' } as ExportFile
  downloadExport(file, ' Heater & Co! ')
  downloadExport(file, 'Θερμοσίφωνας')
  expect(names).toEqual(['ergo-heater-co-2026-10-01.json', 'ergo-workflows-2026-10-01.json'])
})

it('times read naturally', () => {
  vi.useFakeTimers({ now: Date.parse('2026-12-01T12:00:00Z') })
  expect(ago(null)).toBe('—')
  expect(ago('2026-12-01T12:00:05Z')).toBe('0 s ago')
  expect(ago('2026-12-01T11:59:30Z')).toBe('30 s ago')
  expect(ago('2026-12-01T11:30:00Z')).toBe('30 min ago')
  expect(ago('2026-12-01T09:00:00Z')).toBe('3 h ago')
  expect(ago('2026-11-01T09:00:00Z')).toBe(new Date('2026-11-01T09:00:00Z').toLocaleDateString())
  expect(clock(undefined)).toBe('—')
  expect(clock('2026-12-01T12:00:00Z')).toMatch(/\d\d/)
  expect(runDuration(run())).toBe('1.5 s')
  expect(runDuration(run({ finished_at: '2026-12-01T10:00:00.020Z' }))).toBe('20 ms')
  expect(runDuration(run({ finished_at: null, status: 'running' }))).toBe('…')
  expect(runDuration(run({ finished_at: null, status: 'interrupted' }))).toBe('—')
})
