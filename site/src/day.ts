import type { Copy, Setup } from './api/types.ts'
import { add } from './decimal.ts'
import { isMissed } from './words.ts'

/** Null: not known. */
export type Pnl = { total: string | null; pricesAt: string | null; notKnownIn: number }

const add2 = (a: string | null, b: string | null): string | null => (a === null || b === null ? null : add(a, b))

/** One result that is missing makes the sum not known. A setup that cannot be read may have one too, and the results of a deleted one are gone. */
export function dayPnl(setups: Setup[]): Pnl {
  const results = setups.flatMap((row) => row.followers.map((one) => one.pnlToday))
  const isKnown = results.length > 0 && setups.every((row) => row.state !== 'unreadable')
  const times = setups.flatMap((row) => (row.pricesAt === null ? [] : [row.pricesAt]))
  return {
    total: isKnown ? results.reduce(add2, '0') : null,
    pricesAt: times.reduce<string | null>((a, b) => (a !== null && Date.parse(a) <= Date.parse(b) ? a : b), null),
    notKnownIn: results.filter((row) => row === null).length,
  }
}

export type Counts = { copied: number; missed: number; notKnown: number; slowestMs: number | null }

export function countCopies(copies: Copy[]): Counts {
  const filled = copies.filter((row) => row.filledUnits > 0)
  const delays = filled.flatMap((row) => (row.delayMs === null ? [] : [row.delayMs]))
  return {
    copied: filled.length,
    missed: copies.filter(isMissed).length,
    notKnown: copies.filter((row) => row.state === 'notKnown').length,
    slowestMs: delays.length > 0 ? Math.max(...delays) : null,
  }
}
