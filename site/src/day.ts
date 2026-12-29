import { get } from './api/client.ts'
import type { Copy, CopyPage, Setup, SetupDetail } from './api/types.ts'
import { add } from './decimal.ts'
import { indiaDay } from './format.ts'
import { isMissed } from './words.ts'

export type Day = { setups: Setup[]; pnl: Pnl; copies: CopyPage }
/** Null: not known. */
export type Pnl = { total: string | null; pricesAt: string | null; notKnownIn: number }

const add2 = (a: string | null, b: string | null): string | null => (a === null || b === null ? null : add(a, b))

/** One result that is missing makes the sum not known. A setup that cannot be read may have one too. */
export function dayPnl(setups: Setup[], details: (SetupDetail | null)[]): Pnl {
  const results = details.flatMap((detail, i) => (detail ?? setups[i])?.followers.map((row) => row.pnlToday) ?? [])
  const isReadable = setups.every((row) => row.state !== 'unreadable')
  const times = details.flatMap((detail) => (detail?.pricesAt ? [detail.pricesAt] : []))
  const oldest = times.reduce<string | null>((a, b) => (a !== null && Date.parse(a) <= Date.parse(b) ? a : b), null)
  return {
    total: isReadable ? results.reduce(add2, '0') : null,
    pricesAt: oldest,
    notKnownIn: results.filter((row) => row === null).length,
  }
}

/** The list of setups has no time for its prices, so each setup is asked for its own. */
export async function askDay(signal: AbortSignal): Promise<Day> {
  const [setups, copies] = await Promise.all([
    get<Setup[]>('/setups', signal),
    get<CopyPage>(`/copies?day=${indiaDay(Date.now())}`, signal),
  ])
  // One that does not answer takes away its time only, not the page.
  const details = await Promise.all(setups.map((row) =>
    row.state === 'unreadable' ? null : get<SetupDetail>(`/setups/${encodeURIComponent(row.id)}`, signal).catch(() => null)))
  return { setups, copies, pnl: dayPnl(setups, details) }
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
