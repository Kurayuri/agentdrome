import { expect, it } from 'vitest'
import { evidence } from '../../src/management/automation/Check'
import { conditions, preferenceKey } from '../../src/management/automation/TargetAlerts'

it('does not transfer text, diagnostics or extra report fields to another node', () => {
  const privateText = 'sensitive fixture body'
  const summary = evidence({
    schema: 'fpd-detection-v1', request: { model: 'test-a', count: 2, api_key: privateText },
    rounds: [{
      samples: [{ state: 'complete', output: privateText }, { state: 'complete', output: '' }],
      outputs: [privateText, '  '], error: privateText,
      analysis: { prediction: 'test-b', evidence: { prompt: privateText }, used_outputs: 2 },
    }],
  })
  expect(JSON.stringify(summary)).not.toContain(privateText)
  expect(summary.rounds[0].outputs).toEqual(['present', ''])
  expect(summary.rounds[0].samples[1].output).toBe('')
  expect(summary.rounds[0].error).toBe(true)
  expect(summary.rounds[0].analysis.used_outputs).toBe(2)
  expect(() => evidence({ model: 'sk-private' })).toThrow()
})

it('isolates notification subscriptions by active credential and target', () => {
  const selected = preferenceKey('n', 'current', 'a')
  expect(selected).not.toBe(preferenceKey('n', 'current', 'b'))
  expect(selected).not.toBe(preferenceKey('n', 'replacement', 'a'))
  expect(selected).not.toBe(preferenceKey('n', undefined, 'a'))
  expect(selected).not.toBe(preferenceKey('m', 'current', 'a'))
})

it('rejects the entire alert result on an unknown key or invalid condition', () => {
  const key = 'c'.repeat(64)
  expect(conditions({ [key]: null })).toEqual(new Map([[key, null]]))
  expect(conditions({ [key]: true, partial: false })).toBeUndefined()
  expect(conditions({ [key]: 'unknown' })).toBeUndefined()
  expect(conditions(false)).toBeUndefined()
})
