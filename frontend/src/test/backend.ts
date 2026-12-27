// A stand-in for the ergo backend: answers `fetch` from a table of routes, and
// remembers what was asked.

import { vi } from 'vitest'
import type { Entity, Graph, NodeKind, NodeSchema, Ready, Run, RunDetail, RunNode, Workflow } from '../api.ts'

export type Call = { method: string; path: string; query: URLSearchParams; body: any }
type Answer = unknown | Promise<unknown>
type Route = (call: Call) => Answer

/** An error answer, as the backend sends them. */
export const refuse = (status: number, error?: string, issues?: unknown[]) =>
  new Response(JSON.stringify({ error, issues }), { status, statusText: 'Refused' })

/** An answer that arrives when the test says so. */
export function later<T>() {
  let resolve!: (v: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

export class Backend {
  calls: Call[] = []
  private routes = new Map<string, Route>()

  constructor() {
    vi.stubGlobal('fetch', async (input: string, init: RequestInit = {}) => {
      const url = new URL(input, 'http://ergo/')
      const call: Call = {
        method: init.method ?? 'GET',
        path: url.pathname.slice(1),
        query: url.searchParams,
        body: init.body ? JSON.parse(String(init.body)) : undefined,
      }
      this.calls.push(call)
      const route = this.routes.get(`${call.method} ${call.path}`)
      if (!route) return refuse(404, `no route ${call.method} ${call.path}`)
      const answer = await route(call)
      return answer instanceof Response ? answer : new Response(JSON.stringify(answer ?? {}))
    })
    this.on('GET ready', () => ready())
    this.on('GET api/nodes', () => schemas)
    this.on('GET api/entities', () => entities)
    this.on('GET api/workflows', () => [])
    this.on('GET api/runs', () => [])
  }

  on(route: string, answer: Route) {
    this.routes.set(route, answer)
    return this
  }

  /** The network is down for this route. */
  down(route: string) {
    return this.on(route, () => {
      throw new TypeError('Failed to fetch')
    })
  }

  asked(route: string) {
    return this.calls.filter((c) => `${c.method} ${c.path}` === route)
  }
}

export function ready(over: { mqtt?: Partial<Ready['checks']['mqtt']>; ha?: Partial<Ready['checks']['ha_websocket']> } = {}): Ready {
  return {
    status: 'ok',
    version: '1.2.3',
    uptime_s: 125,
    checks: {
      ha_websocket: { ok: true, error: null, last_event_at: null, ha_version: '2026.12.0', ...over.ha },
      mqtt: { ok: true, enabled: true, configured: true, connected: true, broker: 'core:1883', error: null, ...over.mqtt },
      database: { ok: true, error: null },
      scheduler: { ok: true, time_zone: 'Europe/Athens' },
    },
  }
}

export const entities: Entity[] = [
  { entity_id: 'light.hall', name: 'Hall light', state: 'off', domain: 'light' },
  { entity_id: 'sensor.temp', name: 'Temperature', state: '21', domain: 'sensor', unit: '°C' },
  { entity_id: 'select.mode', name: 'Mode', state: 'eco', domain: 'select', options: ['eco', 'boost'] },
]

function schema(type: string, kind: NodeKind, title: string, over: Partial<NodeSchema> = {}): NodeSchema {
  return { type, kind, title, description: `${title}.`, fields: [], ports: ['out'], input: {}, output: {}, ...over }
}

const text = { type: 'string', description: 'Some text' }

export const schemas: NodeSchema[] = [
  schema('trigger.manual', 'trigger', 'By hand', { output: { properties: { kind: text, time: text } } }),
  schema('trigger.state', 'trigger', 'State change', { output: { properties: { to: text, time: text, to_state: { type: 'object' } } } }),
  schema('trigger.cron', 'trigger', 'Schedule', { fields: [{ type: 'cron', key: 'cron', label: 'Cron', required: true, default: '0 7 * * *' }] }),
  schema('trigger.mqtt', 'trigger', 'MQTT message'),
  schema('ha.action', 'action', 'Home Assistant action'),
  schema('ha.notify', 'action', 'Notify'),
  schema('push.send', 'action', 'Web push'),
  schema('mqtt.publish', 'action', 'Publish'),
  schema('http.request', 'action', 'HTTP request'),
  schema('http.download', 'data', 'Download'),
  schema('data.parse', 'data', 'Parse', { fields: [{ type: 'select', options: ['auto', 'xml', 'json', 'csv'], key: 'format', label: 'Format', required: false }] }),
  schema('data.filter', 'data', 'Filter', { ports: ['out', 'empty'], output: { properties: { items: { type: 'array' }, count: { type: 'integer' } } } }),
  schema('data.map', 'data', 'Map'),
  schema('text.compose', 'transform', 'Compose', { output: { properties: { text } } }),
  schema('flow.if', 'flow', 'If', { ports: ['true', 'false'] }),
  schema('flow.delay', 'flow', 'Delay', { fields: [{ type: 'number', key: 'amount', label: 'For', required: true, default: 5 }] }),
  schema('flow.wait', 'flow', 'Wait until', { ports: ['out', 'timeout'] }),
  schema('x.new', 'action', 'Something new', {
    fields: [
      { type: 'text', key: 'a', label: 'A text', required: true, help: 'Any text' },
      { type: 'select', options: ['one', 'two'], key: 'b', label: 'A choice', required: false },
      { type: 'bool', key: 'c', label: 'A switch', required: false },
    ],
  }),
]

export const graph = (nodes: [id: string, type: string, config?: unknown][] = [], edges: [from: string, to: string, port?: string][] = []): Graph => ({
  schema_version: 1,
  mode: 'single',
  nodes: nodes.map(([id, type, config], i) => ({ id, type, config: (config ?? {}) as Record<string, unknown>, position: { x: i * 370, y: 0 } })),
  edges: edges.map(([from, to, fromPort = 'out']) => ({ from, fromPort, to })),
})

export const workflow = (over: Partial<Workflow> = {}): Workflow => ({
  id: 'w1',
  name: 'Hall',
  enabled: true,
  draft: graph([['n1', 'trigger.manual'], ['n2', 'text.compose', { template: 'hi' }]], [['n1', 'n2']]),
  active_version: null,
  dirty: true,
  manual_trigger: null,
  created_at: '2026-12-01T10:00:00Z',
  updated_at: '2026-12-01T10:00:00Z',
  last_run: null,
  ...over,
})

export const run = (over: Partial<Run> = {}): Run => ({
  id: 'r1',
  workflow_id: 'w1',
  version: 1,
  trigger_node: 'n1',
  trigger: { kind: 'manual' },
  status: 'success',
  error: null,
  started_at: '2026-12-01T10:00:00Z',
  finished_at: '2026-12-01T10:00:01.500Z',
  ...over,
})

export const runNode = (over: Partial<RunNode> = {}): RunNode => ({
  seq: 0,
  node_id: 'n1',
  node_type: 'trigger.manual',
  port: 'out',
  input: {},
  config: {},
  output: {},
  error: null,
  attempts: [{ started_at: '2026-12-01T10:00:00Z', duration_ms: 5 }],
  logs: [],
  started_at: '2026-12-01T10:00:00Z',
  duration_ms: 5,
  ...over,
})

export const detail = (over: Partial<Run> = {}, nodes: RunNode[] = []): RunDetail => ({ run: run(over), nodes })
