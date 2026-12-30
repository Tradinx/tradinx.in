import { expect, test } from 'vitest'
import { add, floor, isAbove, multiply, subtract } from './decimal.ts'

test('adds and subtracts without losing a paisa', () => {
  expect(add('0.1', '0.2')).toBe('0.3')
  expect(add('-1025.50', '1817')).toBe('791.5')
  expect(subtract('402.95', '402.5')).toBe('0.45')
  expect(subtract('131.5', '131.60')).toBe('-0.1')
})

test('multiplies and rounds down as the service does', () => {
  expect(floor(multiply('0.29', '100'))).toBe(29n)
  expect(floor('1.99')).toBe(1n)
  expect(floor('-0.5')).toBe(-1n)
})

test('compares by value, not by text', () => {
  expect(isAbove('10', '9.5')).toBe(true)
  expect(isAbove('0.00', '0')).toBe(false)
})

test('something that is no number is an error and never 0', () => {
  for (const text of ['', 'NaN', '1e3', '1,000', '.5', ' 1']) {
    expect(() => add(text, '1'), text).toThrow()
  }
})
