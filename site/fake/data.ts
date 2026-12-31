/** Sample data only. Nothing here is a real account, order or result. */

import type { Account, Copy, CopyState, Follower, OpenUnits, SetupDetail, Size } from '../src/api/types.ts'

type Instrument = { id: string; name: string; lot: number }
export const CE: Instrument = { id: 'NFO:45001', name: 'NIFTY 29 Dec 26200 CE', lot: 65 }
export const PE: Instrument = { id: 'NFO:45002', name: 'NIFTY 29 Dec 26000 PE', lot: 65 }
export const BANK: Instrument = { id: 'NFO:45003', name: 'BANKNIFTY 29 Dec 59500 CE', lot: 30 }

const LATE_FILLS = 'Can only be a follower. Cirrus sees its fills too late to copy them'
const NO_LOGIN = 'Log in at the broker first'

const account = (id: string, name: string, tail: string, change: Partial<Account> = {}): Account => ({
  id, broker: id.replace(/\d+$/, ''), name, tail, isPaper: false, isLoggedIn: true, canLead: true,
  notALead: null, notAFollower: null, inSetup: null, ...change,
})
const paper = (id: string, tail: string, inSetup: string | null = null): Account =>
  account(id, 'Paper account', tail, { isPaper: true, inSetup })

export const MAIN = 'main'
export const PRACTICE = 'practice'

export const ACCOUNTS: Account[] = [
  account('zerodha', 'Zerodha', '4821', { inSetup: MAIN }),
  account('dhan', 'Dhan', '1190', { inSetup: MAIN }),
  account('upstox', 'Upstox', '7734', { inSetup: MAIN }),
  account('fyers', 'Fyers', '0258', { inSetup: MAIN, canLead: false, notALead: LATE_FILLS }),
  account('angel', 'Angel One', '6402', { isLoggedIn: false, notALead: NO_LOGIN, notAFollower: NO_LOGIN }),
  account('kotak', 'Kotak Neo', '3315'),
  account('dhan2', 'Dhan', '5560'),
  paper('paper', 'practice 1', MAIN),
  paper('paper2', 'practice 2', PRACTICE),
  paper('paper3', 'practice 3', PRACTICE),
  paper('paper4', 'practice 4'),
]

export const openUnits = (accountId: string, { id, name, lot }: Instrument, lots: number): OpenUnits => ({
  account: accountId, product: 'intraday', instrument: id, name, units: lots * lot, lots: String(lots), isSold: false,
})

export const follower = (id: string, size: Size, pnlToday: string | null, open: OpenUnits[] | null): Follower => ({
  account: id, size, maxLots: 20, dailyLoss: '10000', maxDelaySecs: 10, maxGapPct: '1',
  segments: ['options', 'futures'], products: ['intraday', 'carryForward'],
  state: 'on', leftOut: null, pnlToday, open,
})

const FOLLOWERS: Follower[] = [
  follower('dhan', { multiplier: '1' }, '4218.75', [openUnits('dhan', CE, 2), openUnits('dhan', PE, 1), openUnits('dhan', BANK, 1)]),
  follower('upstox', { multiplier: '0.5' }, '2056.5', [openUnits('upstox', CE, 1), openUnits('upstox', BANK, 1)]),
  follower('fyers', { fixedLots: 1 }, '2115.75', [openUnits('fyers', CE, 1), openUnits('fyers', PE, 1)]),
  follower('paper', { multiplier: '2' }, '9058', [openUnits('paper', CE, 4), openUnits('paper', PE, 2), openUnits('paper', BANK, 4)]),
]

/** What one fill of the lead became in one account: lots, price, delay, state, reason, text. */
type Outcome = [account: string, lots: number, price: string | null, delayMs: number | null,
  state?: CopyState, reason?: string | null, text?: string | null, wanted?: number]
export type Fill = {
  id: string; time: string; side: 'buy' | 'sell'; instrument: Instrument; leadLots: number; price: string; outcomes: Outcome[]
}

const FILLS: Fill[] = [
  { id: 'f1', time: '09:21:14', side: 'buy', instrument: CE, leadLots: 2, price: '118.4', outcomes: [
    ['dhan', 2, '118.5', 600], ['upstox', 1, '118.55', 700], ['fyers', 1, '118.65', 900], ['paper', 4, '118.4', 400]] },
  { id: 'f2', time: '09:48:02', side: 'buy', instrument: CE, leadLots: 2, price: '112.1', outcomes: [
    ['dhan', 2, '112.15', 500], ['upstox', 1, '112.2', 800], ['fyers', 1, '112.3', 800], ['paper', 4, '112.1', 400]] },
  { id: 'f3', time: '10:36:40', side: 'buy', instrument: PE, leadLots: 1, price: '64.25', outcomes: [
    ['dhan', 1, '64.3', 600], ['upstox', 0, null, null, 'skipped', 'belowOneLot'], ['fyers', 1, '64.35', 700], ['paper', 2, '64.25', 400]] },
  { id: 'f4', time: '11:05:27', side: 'sell', instrument: CE, leadLots: 2, price: '131.6', outcomes: [
    ['dhan', 2, '131.5', 500], ['upstox', 1, '131.4', 700], ['fyers', 1, '131.45', 800], ['paper', 4, '131.6', 400]] },
  { id: 'f5', time: '11:42:09', side: 'buy', instrument: BANK, leadLots: 2, price: '402.5', outcomes: [
    ['dhan', 1, '402.95', 600, 'partlyCopied', 'priceMoved', null, 2], ['upstox', 1, '403.2', 900],
    ['fyers', 0, null, null, 'rejected', null, 'Broker said: not enough margin', 1], ['paper', 4, '402.5', 400]] },
]

/** Comes with "play a lead fill". */
export const NEXT_FILL: Omit<Fill, 'time' | 'outcomes'> = { id: 'n1', side: 'buy', instrument: PE, leadLots: 1, price: '71.8' }

const indiaTime = (day: string, time: string): string => new Date(`${day}T${time}+05:30`).toISOString()

export const copiesOf = (setup: string, fill: Fill, day: string): Copy[] =>
  fill.outcomes.map(([id, lots, price, delayMs, state = 'copied', reason = null, text = null, wanted = lots]) => ({
    id: `${fill.id}-${id}`, at: indiaTime(day, fill.time), setup, account: id, isEntry: fill.side === 'buy',
    side: fill.side, instrument: fill.instrument.id, name: fill.instrument.name,
    units: wanted * fill.instrument.lot, lots: wanted ? String(wanted) : null, filledUnits: lots * fill.instrument.lot,
    leadUnits: fill.leadLots * fill.instrument.lot, leadLots: String(fill.leadLots), price, leadPrice: fill.price, delayMs, state, reason, text, leadFill: fill.id,
  }))

/** Newest first, as the API gives them. */
export const copiesToday = (day: string): Copy[] => [...FILLS].reverse().flatMap((fill) => copiesOf(MAIN, fill, day))

export const mainSetup = (day: string): SetupDetail => ({
  id: MAIN, name: 'Index options', state: 'on', lead: 'zerodha', followers: FOLLOWERS, combineMs: null, start: null, notLoggedIn: [], version: '1',
  leadPnl: '4529', leadOpen: [openUnits('zerodha', CE, 2), openUnits('zerodha', PE, 1), openUnits('zerodha', BANK, 2)],
  feed: 'connected', pricesAt: indiaTime(day, '12:52:10'), lossNotKept: [], copies: [],
})

export const practiceSetup = (): SetupDetail => ({
  id: PRACTICE, name: 'Practice run', state: 'off', lead: 'paper2', combineMs: null, start: null, notLoggedIn: [], version: '1',
  followers: [follower('paper3', { multiplier: '1' }, '0', [openUnits('paper3', PE, 1)])],
  leadPnl: null, leadOpen: null, feed: 'away', pricesAt: null, lossNotKept: [], copies: [],
})
