import { describe, expect, it } from 'vitest'
import { graph, schemas } from '../test/backend.ts'
import { defaults, freeSpot, GAP_Y, nextId, NODE_H, toFlow, toGraph } from './model.ts'

describe('the canvas and the stored graph', () => {
  it('round trip without a change', () => {
    const g = graph([['n1', 'trigger.manual'], ['n2', 'flow.if', { a: [1] }], ['n3', 'text.compose']], [['n1', 'n2'], ['n2', 'n3', 'false']])
    g.nodes[0].label = 'morning'
    const flow = toFlow(g)
    expect(toGraph(flow.nodes, flow.edges)).toEqual(g)
  })

  it('fill in what is missing', () => {
    const g = graph([['n1', 'trigger.manual', null], ['n2', 'text.compose']])
    g.nodes[0].config = null as never
    const { nodes } = toFlow(g)
    expect(nodes[0].data.config).toEqual({})
    nodes[0].position = { x: 1.4, y: 2.6 }
    const back = toGraph(nodes, [{ id: 'e', source: 'n1', target: 'n2' }])
    expect(back.nodes[0].position).toEqual({ x: 1, y: 3 })
    expect(back.edges).toEqual([{ from: 'n1', fromPort: 'out', to: 'n2' }])
  })
})

it('new ids never repeat one in use', () => {
  const { nodes } = toFlow(graph([['n2', 'a'], ['n10', 'a'], ['other', 'a']]))
  expect(nextId(nodes)).toBe('n11')
  expect(nextId([])).toBe('n1')
})

it('new steps land where nothing is', () => {
  const { nodes } = toFlow(graph([['n1', 'a'], ['n2', 'a']]))
  nodes[1].position = { x: 0, y: NODE_H + GAP_Y }
  expect(freeSpot(nodes, 0, 0)).toEqual({ x: 0, y: 2 * (NODE_H + GAP_Y) })
  expect(freeSpot(nodes, 1000, 0)).toEqual({ x: 1000, y: 0 })
})

it('defaults come from the step type', () => {
  expect(defaults(schemas.find((s) => s.type === 'flow.delay')!)).toEqual({ amount: 5 })
})
