import { expect, test } from 'vitest'
import { mainSetup } from '../fake/data.ts'
import { dayPnl } from './day.ts'

test('of several times of prices the oldest is told', () => {
  const setup = mainSetup('2026-12-24')
  const [old, late] = ['2026-12-24T07:00:00Z', '2026-12-24T07:30:00Z']
  expect(dayPnl([{ ...setup, pricesAt: late }, { ...setup, pricesAt: old }, { ...setup, pricesAt: null }]).pricesAt).toBe(old)
})

test('without any follower the result is not known, and never 0', () => {
  expect(dayPnl([]).total).toBeNull()
  expect(dayPnl([{ ...mainSetup('2026-12-24'), followers: [] }]).total).toBeNull()
})
