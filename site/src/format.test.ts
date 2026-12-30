import { expect, test } from 'vitest'
import type { Copy, OpenUnits } from './api/types.ts'
import {
  ageText, clock, copiedText, dayText, indiaDay, listText, openText, price, rupees, seconds, signedPrice, since, unitsText,
} from './format.ts'

const open = (units: number, lots: string | null): OpenUnits => ({
  account: 'a', product: 'intraday', instrument: 'NFO:1', name: 'NIFTY 29 Dec 26200 CE', units, lots, isSold: false,
})

test('money has a sign, whole rupees and Indian groups', () => {
  expect(rupees('4218.6')).toBe('+₹4,219')
  expect(rupees('-1234567.5')).toBe('−₹12,34,568')
  expect(rupees('0.00')).toBe('₹0')
  expect(rupees('-0.4')).toBe('₹0')
})

test('prices keep at least two decimals', () => {
  expect(price('402.5')).toBe('402.50')
  expect(price('83.1275')).toBe('83.1275')
  expect(signedPrice('0.45')).toBe('+0.45')
  expect(signedPrice('-0.1')).toBe('−0.10')
  expect(signedPrice('0')).toBe('0.00')
})

test('times are in India whatever the clock of the computer says', () => {
  expect(clock('2026-12-24T07:22:10Z')).toBe('12:52:10')
  expect(indiaDay(Date.parse('2026-12-24T18:29:59Z'))).toBe('2026-12-24')
  expect(indiaDay(Date.parse('2026-12-24T18:30:00Z'))).toBe('2026-12-25')
  expect(dayText('2026-12-24')).toBe('24 December')
})

test('a time of another day says the day', () => {
  const now = Date.parse('2026-12-24T07:22:10Z')
  expect(since('2026-12-24T05:36:00Z', now)).toBe('11:06')
  expect(since('2026-12-23T05:36:00Z', now)).toBe('23 December, 11:06')
})

test('open units are lots when all of them are known, else units', () => {
  expect(openText([])).toBe('0 lots')
  expect(openText([open(65, '1')])).toBe('1 lot')
  expect(openText([open(130, '2'), open(30, '1.0')])).toBe('3 lots')
  expect(openText([open(130, '2'), open(30, null)])).toBe('160 units')
  expect(unitsText(open(1, null))).toBe('1 unit')
})

test('a copy says how much of it has filled', () => {
  const copy = { units: 60, lots: '2', filledUnits: 30 } as Copy
  expect(copiedText(copy)).toBe('1 of 2 lots')
  expect(copiedText({ ...copy, filledUnits: 60 })).toBe('2 lots')
  expect(copiedText({ ...copy, filledUnits: 0 })).toBe('')
  expect(copiedText({ ...copy, filledUnits: 20 })).toBe('20 of 60 units')
  expect(copiedText({ ...copy, lots: null })).toBe('30 of 60 units')
})

test('delays and ages', () => {
  expect(seconds(640)).toBe('0.6s')
  expect(seconds(20)).toBe('0.1s')
  expect(ageText(0)).toBe('1 second ago')
  expect(ageText(40_000)).toBe('40 seconds ago')
  expect(ageText(61_000)).toBe('1 minute ago')
  expect(ageText(7_300_000)).toBe('2 hours ago')
})

test('names in a row', () => {
  expect(listText(['A'])).toBe('A')
  expect(listText(['A', 'B', 'C'])).toBe('A, B and C')
})
