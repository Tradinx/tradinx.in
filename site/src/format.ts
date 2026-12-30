import type { Copy, OpenUnits } from './api/types.ts'
import { add, floor, isNegative, negate } from './decimal.ts'

/** A real minus, which is as wide as the plus. */
const MINUS = '−'
const INDIA = 'Asia/Kolkata'
const SECOND = 1000

const count = (n: number | bigint, one: string, many: string): string =>
  `${n.toLocaleString('en-IN')} ${n === 1 || n === 1n ? one : many}`

/** Rounded half away from zero to whole rupees. */
export function wholeRupees(amount: string): string {
  const size = isNegative(amount) ? negate(amount) : amount
  return `₹${floor(add(size, '0.5')).toLocaleString('en-IN')}`
}

/** A result with its sign. */
export function rupees(amount: string): string {
  const text = wholeRupees(amount)
  if (text === '₹0') return text
  return `${isNegative(amount) ? MINUS : '+'}${text}`
}

export function price(amount: string): string {
  const [whole, part = ''] = amount.split('.')
  return `${whole}.${part.padEnd(2, '0')}`
}

export function signedPrice(difference: string): string {
  if (isNegative(difference)) return `${MINUS}${price(negate(difference))}`
  return floor(difference) === 0n && /^0(\.0*)?$/.test(difference) ? price(difference) : `+${price(difference)}`
}

/** `1.0` and `1` are the same number of lots. */
const plain = (amount: string): string => add(amount, '0')

export const lotsText = (lots: string | number): string => {
  const text = plain(String(lots))
  return `${text} ${text === '1' ? 'lot' : 'lots'}`
}

export const unitsText = (row: { units: number; lots: string | null }): string =>
  row.lots === null ? count(Math.abs(row.units), 'unit', 'units') : lotsText(row.lots)

export function openText(open: OpenUnits[]): string {
  const lots = open.map((row) => row.lots)
  if (lots.every((row) => row !== null)) return lotsText(lots.reduce((sum, row) => add(sum, row), '0'))
  return count(open.reduce((sum, row) => sum + Math.abs(row.units), 0), 'unit', 'units')
}

/** How much of a copy has filled: "1 of 2 lots". Empty when nothing has. */
export function copiedText({ units, lots, filledUnits }: Pick<Copy, 'units' | 'lots' | 'filledUnits'>): string {
  if (filledUnits === 0) return ''
  if (filledUnits === units) return unitsText({ units, lots })
  const filled = lots === null ? Number.NaN : (Number(lots) * filledUnits) / units
  return Number.isInteger(filled) ? `${filled} of ${lotsText(lots ?? '0')}` : `${filledUnits} of ${count(units, 'unit', 'units')}`
}

/** Never 0, because no copy is there at once. */
export const seconds = (ms: number): string => `${Math.max(0.1, ms / SECOND).toFixed(1)}s`

/** "A, B and C" */
export const listText = (names: string[]): string =>
  names.length > 1 ? `${names.slice(0, -1).join(', ')} and ${names.at(-1)}` : names.join('')

const inIndia = (options: Intl.DateTimeFormatOptions) =>
  new Intl.DateTimeFormat('en-GB', { timeZone: INDIA, hourCycle: 'h23', ...options })

const CLOCK = inIndia({ hour: '2-digit', minute: '2-digit', second: '2-digit' })
const SHORT_CLOCK = inIndia({ hour: '2-digit', minute: '2-digit' })
const DAY = inIndia({ day: 'numeric', month: 'long' })
const DAY_PARTS = new Intl.DateTimeFormat('en-CA', { timeZone: INDIA, year: 'numeric', month: '2-digit', day: '2-digit' })

export const clock = (time: string | number): string => CLOCK.format(new Date(time))

/** The day in India, as `YYYY-MM-DD`. */
export const indiaDay = (time: number): string => DAY_PARTS.format(new Date(time))

export const dayText = (day: string): string => DAY.format(new Date(`${day}T12:00:00+05:30`))

/** With the day when it was not today. */
const withDay = (time: string, now: number, text: string): string => {
  const day = indiaDay(Date.parse(time))
  return day === indiaDay(now) ? text : `${dayText(day)}, ${text}`
}
export const since = (time: string, now: number): string => withDay(time, now, SHORT_CLOCK.format(new Date(time)))
export const asOf = (time: string, now: number): string => withDay(time, now, clock(time))

const AGES: [number, string][] = [[3600, 'hour'], [60, 'minute'], [1, 'second']]

export function ageText(ms: number): string {
  const age = Math.max(1, Math.floor(ms / SECOND))
  const [size, name] = AGES.find(([size]) => age >= size) ?? [1, 'second']
  return `${count(Math.floor(age / size), name, `${name}s`)} ago`
}
