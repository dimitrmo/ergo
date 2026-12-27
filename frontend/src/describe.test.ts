import { describe, expect, it } from 'vitest'
import {
  actionWords,
  describeDays,
  describeDuration,
  describeNode,
  describeSchedule,
  describeWorkflow,
  nodeIcon,
  notifyTarget,
  parseCron,
  suggestedStates,
  toCron,
} from './describe.ts'
import { entities, graph, schemas } from './test/backend.ts'

describe('schedules', () => {
  it.each([
    ['0 7 * * *', 'Every day at 07:00'],
    ['30 18 * * 1-5', 'Weekdays at 18:30'],
    ['0 9 * * 0,6', 'Weekends at 09:00'],
    ['0 9 * * sat,sun', 'Weekends at 09:00'],
    ['5 6 * * 7', 'Every Sunday at 06:05'],
    ['15 * * * *', 'Every hour at :15'],
    ['*/1 * * * *', 'Every minute'],
    ['*/10 * * * *', 'Every 10 minutes'],
    ['0 7 1 * *', 'On schedule 0 7 1 * *'],
    ['0 7 * * 1,3', 'On schedule 0 7 * * 1,3'],
    ['* * * * * *', 'On schedule * * * * * *'],
    ['whenever', 'On schedule whenever'],
    ['  ', 'Pick a schedule'],
  ])('%s reads as "%s"', (cron, words) => expect(describeSchedule(cron)).toBe(words))

  it('come back the same from cron', () => {
    for (const cron of ['0 7 * * *', '30 18 * * 1-5', '0 9 * * 0,6', '5 6 * * 3', '15 * * * *', '*/10 * * * *', 'a b'])
      expect(toCron(parseCron(cron))).toBe(cron)
  })
})

describe('steps in words', () => {
  it.each<[string, Record<string, unknown>, string]>([
    ['trigger.state', {}, 'Pick something to watch'],
    ['trigger.state', { entity_id: 'light.hall', to: 'on' }, 'Hall light turns on'],
    ['trigger.state', { entity_id: 'light.hall', to: 'on', from: 'off' }, 'Hall light turns on (from off)'],
    ['trigger.state', { entity_id: 'light.gone', from: 'off' }, 'light.gone changes from off'],
    ['trigger.cron', { cron: '0 7 * * *' }, 'Every day at 07:00'],
    ['trigger.manual', {}, 'You start it by hand'],
    ['trigger.mqtt', {}, 'Choose a topic to listen on'],
    ['trigger.mqtt', { topic: 'a/b' }, 'A message arrives on a/b'],
    ['trigger.mqtt', { topic: 'a/b', payload: 'on' }, 'a/b says on'],
    ['ha.action', {}, 'Choose an action'],
    ['ha.action', { action: 'script.bye' }, 'Run script.bye'],
    ['ha.action', { action: 'light.turn_on', entity_id: 'light.hall, light.b' }, 'Turn on Hall light and 1 more'],
    ['ha.action', { action: 'climate.set_temperature', entity_id: '{{x}}' }, 'Set temperature of {{x}}'],
    ['ha.notify', {}, 'Choose who to notify'],
    ['ha.notify', { service: 'notify.mobile_app_pixel_7', message: 'Hi' }, 'Notify pixel 7: “Hi”'],
    ['push.send', {}, 'Push to all browsers'],
    ['push.send', { to: 'x', message: 'm'.repeat(40) }, `Push to one browser: “${'m'.repeat(32)}…”`],
    ['flow.if', {}, 'If a condition holds'],
    ['flow.if', { mode: 'jsonata', jsonata: "to = 'on'" }, "If to = 'on'"],
    ['flow.if', { mode: 'expression', expression: 'x'.repeat(50) }, `If ${'x'.repeat(44)}…`],
    ['flow.if', { rules: [{ field: '{{ trigger.to }}', op: 'not_equals', value: 'on' }] }, 'If trigger.to is not on'],
    ['flow.if', { match: 'any', rules: [{ field: 'a', op: 'exists' }, {}] }, 'If a is set (or 1 more)'],
    ['flow.if', { rules: [{ kind: 'time', after: '22:00', before: '07:00' }] }, 'If between 22:00 and 07:00'],
    ['flow.if', { rules: [{ kind: 'time', before: '07:00' }] }, 'If before 07:00'],
    ['flow.if', { rules: [{ kind: 'time' }] }, 'If at a time'],
    ['flow.if', { rules: [{ kind: 'weekday', days: [1, 3] }] }, 'If on Mon, Wed'],
    ['flow.if', { rules: [{ kind: 'sun', sun: 'after_sunset' }] }, 'If after sunset'],
    ['flow.if', { rules: [{ kind: 'sun', sun: 'eclipse' }] }, 'If the sun'],
    ['flow.delay', { amount: 1, unit: 'hours' }, 'Wait 1 hour'],
    ['flow.wait', {}, 'Pick what to wait for'],
    ['flow.wait', { entity_id: 'light.hall' }, 'Wait until Hall light is …'],
    ['mqtt.publish', {}, 'Choose where to send it'],
    ['mqtt.publish', { topic: 'a/b' }, 'Send a message to a/b'],
    ['http.request', {}, 'Choose where to send it'],
    ['http.request', { url: 'https://x.io/' }, 'POST x.io'],
    ['http.download', {}, 'Choose what to download'],
    ['http.download', { url: 'https://{{ h }}/' }, 'Download https://{{ h }}/'],
    ['data.parse', { format: 'xml' }, 'Read it as XML'],
    ['data.parse', { format: 'auto' }, 'Read it as data'],
    ['data.filter', {}, 'Choose what to keep'],
    ['data.filter', { rules: [{ field: 'n', op: 'greater_than', value: '3' }] }, 'Keep items where n > 3'],
    ['data.map', {}, 'Choose the fields to keep'],
    ['data.map', { mode: 'jsonata' }, 'Choose how to reshape it'],
    ['data.map', { mode: 'jsonata', expression: 'a' }, 'Reshape it with JSONata'],
    ['data.map', { fields: ['a', 'b', 'c', 'd'].map((name) => ({ name })) }, 'Keep a, b, c and 1 more'],
    ['text.compose', {}, 'Choose the message'],
    ['text.compose', { template: 't'.repeat(41) }, `Write “${'t'.repeat(40)}…”`],
    ['x.unknown', {}, 'x.unknown'],
  ])('%s %j', (type, config, words) => expect(describeNode(type, config, entities)).toBe(words))

  // A workflow made through the API or an import can hold anything, and one
  // that can't be described must not take the whole list down.
  it('any settings at all can be described', () => {
    const odd = [null, undefined, 7, true, '', 'x', [], [null], [7], {}, [{ kind: 'weekday', days: 5 }], [{ kind: 'weekday', days: [null, 9] }], [{ field: 7, op: {} }]]
    const keys = ['entity_id', 'to', 'cron', 'topic', 'payload', 'action', 'rules', 'match', 'jsonata', 'expression', 'fields', 'amount', 'unit', 'url', 'method', 'format', 'template', 'message', 'service', 'state']
    for (const { type } of schemas) {
      for (const config of odd) expect(typeof describeNode(type, config as never, entities)).toBe('string')
      for (const mode of [undefined, 'rules', 'jsonata', 'expression', 9])
        for (const value of odd) {
          const config = Object.fromEntries([['mode', mode], ...keys.map((k) => [k, value])])
          expect(typeof describeNode(type, config, entities), `${type} ${JSON.stringify(config)}`).toBe('string')
        }
    }
  })

  it('small helpers', () => {
    expect(describeDays([6, 0])).toBe('at weekends')
    expect(describeDays([5, 4, 3, 2, 1, 1])).toBe('on weekdays')
    expect(describeDays([0, 1, 2, 3, 4, 5, 6])).toBe('on any day')
    expect(describeDuration('', null)).toBe('? minutes')
    expect(notifyTarget('notify.persistent_notification')).toBe('Home Assistant')
    expect(actionWords('odd')).toBe('Odd')
  })
})

it('whole workflows in words', () => {
  expect(describeWorkflow(graph(), entities)).toEqual({ when: 'No trigger yet', then: 'nothing yet' })
  const g = graph([
    ['a', 'trigger.manual'],
    ['b', 'trigger.state', { entity_id: 'light.hall' }],
    ['c', 'flow.delay', { amount: 5 }],
    ['d', 'mqtt.publish', { topic: 'x' }],
  ])
  expect(describeWorkflow(g, entities)).toEqual({
    when: 'You start it by hand, or Hall light changes',
    then: 'wait 5 minutes, then send a message to x',
  })
})

it('suggests states that fit the entity', () => {
  const of = (domain: string, options?: string[]) => suggestedStates({ entity_id: `${domain}.x`, name: 'x', state: '', domain, options })
  expect(suggestedStates(undefined)).toEqual([])
  expect(of('select', ['eco'])).toEqual(['eco'])
  expect(of('light')).toEqual(['on', 'off'])
  expect(of('person')).toEqual(['home', 'not_home'])
  expect(of('cover')).toEqual(['open', 'closed'])
  expect(of('lock')).toEqual(['locked', 'unlocked'])
  expect(of('sensor')).toEqual([])
})

it('every step type has its own icon', () => {
  const icons = schemas.filter((s) => s.type !== 'x.new').map((s) => nodeIcon(s.type))
  expect(new Set(icons).size).toBe(icons.length)
  expect(nodeIcon('x.new')).toBe('dots')
})
