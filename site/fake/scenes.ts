/** The states that the made-up API can be in, the same as those of the mockups. */

import type { Account, Alert, Copy, SetupDetail } from '../src/api/types.ts'
import { ACCOUNTS, BANK, CE, copiesToday, MAIN, mainSetup, openUnits, practiceSetup } from './data.ts'

export const SCENES = ['normal', 'problems', 'feed', 'removed', 'empty', 'error', 'slow'] as const
export type Scene = (typeof SCENES)[number]

export type State = {
  isLoggedIn: boolean
  paperOnly: boolean
  isCopying: boolean
  accounts: Account[]
  setups: SetupDetail[]
  copies: Copy[]
  alerts: Alert[]
  /** Nobody answers at all. */
  isAway: boolean
  /** Before each answer. */
  delayMs: number
}

const at = (day: string, time: string): string => new Date(`${day}T${time}+05:30`).toISOString()

const alert = (day: string, time: string, id: string, change: Partial<Alert> & Pick<Alert, 'kind' | 'title' | 'text'>): Alert => ({
  id, seen: `${id}-1`, isUrgent: true, setup: null, account: null, since: at(day, time), at: at(day, time), can: [], ...change,
})

const loginAlert = (day: string): Alert => alert(day, '08:55', 'login', {
  kind: 'loginNeeded', isUrgent: false, account: 'angel', can: ['brokerLogin'], title: 'Broker login needed',
  text: 'Angel One 6402 needs today’s login. Until then nothing is copied there, exits included.',
})

const problemAlerts = (day: string): Alert[] => [
  alert(day, '11:06', 'exit', {
    kind: 'exitNeeded', setup: MAIN, account: 'fyers', can: ['exit', 'done'], title: 'Exit needed',
    text: `The exit of 1 lot of ${CE.name} in Fyers 0258 did not go through: the broker did not accept it. It is tried again with the lead’s next exit, or when the market opens next.`,
  }),
  alert(day, '11:42', 'unknown', {
    kind: 'unknownResult', setup: MAIN, account: 'upstox', can: ['done'], title: 'Result not known',
    text: `Nobody answered what became of the order for 1 lot of ${BANK.name} in Upstox 7734. TradinX looks for it until the end of the day and never sends it twice. Check the position in your broker’s app before you do anything.`,
  }),
  alert(day, '12:20', 'loss', {
    kind: 'dailyLoss', isUrgent: false, setup: MAIN, account: 'paper', title: 'Daily loss stop hit',
    text: 'Paper account practice 1 takes no new trades until tomorrow. What it holds stays open, and the lead’s exits are still copied.',
  }),
  loginAlert(day),
]

const PROBLEM_COPIES: Record<string, Partial<Copy>> = {
  'f4-fyers': { state: 'rejected', filledUnits: 0, price: null, delayMs: null, text: 'The broker did not accept the exit' },
  'f5-upstox': { state: 'notKnown', filledUnits: 0, price: null, delayMs: null },
}

function problemSetup(day: string): SetupDetail {
  const setup = mainSetup(day)
  const pnl: Record<string, string | null> = { dhan: '-1025.25', upstox: null, fyers: '1845.75', paper: '-11918' }
  return {
    ...setup,
    leadPnl: '-5959',
    followers: setup.followers.map((row) => ({
      ...row,
      pnlToday: pnl[row.account] ?? null,
      state: row.account === 'paper' ? 'lossStop' : row.state,
      open: row.account === 'fyers' ? [openUnits('fyers', CE, 2), ...(row.open ?? []).slice(1)] : row.open,
    })),
  }
}

const normal = (day: string): State => ({
  isLoggedIn: true, paperOnly: false, isCopying: true, accounts: ACCOUNTS, setups: [mainSetup(day), practiceSetup()],
  copies: copiesToday(day), alerts: [loginAlert(day)], isAway: false, delayMs: 0,
})

const CHANGES: Record<Scene, (state: State, day: string) => Partial<State>> = {
  normal: () => ({}),
  problems: (state, day) => ({
    setups: [problemSetup(day), practiceSetup()],
    copies: state.copies.map((row) => ({ ...row, ...PROBLEM_COPIES[row.id] })),
    alerts: problemAlerts(day),
  }),
  feed: (state, day) => ({
    setups: state.setups.map((row) => ({ ...row, feed: 'away' })),
    alerts: [alert(day, '12:52', 'feed', {
      kind: 'feedLost', title: 'No live connection to Cirrus',
      text: 'Until it is back, nothing the lead does is copied, and that includes exits. Check your positions in your broker’s app. This goes away by itself.',
    })],
  }),
  removed: (state, day) => ({
    setups: state.setups.map((row) => ({ ...row, state: 'off', feed: 'away' })),
    alerts: [alert(day, '12:52', 'access', {
      kind: 'accessRemoved', can: ['cirrusLogin'], title: 'Cirrus access was removed',
      text: 'All setups were turned off, and nothing closes what is still open. Close it in your broker’s app. Logging in again does not close it. You need it before you can turn a setup on.',
    })],
  }),
  empty: () => ({ accounts: [], setups: [], copies: [], alerts: [] }),
  error: () => ({ isAway: true }),
  slow: () => ({ delayMs: 3000 }),
}

export function sceneOf(scene: Scene, day: string): State {
  const start = normal(day)
  return { ...start, ...CHANGES[scene](start, day) }
}

/** For the way from the login to the first copy: accounts, but no setup yet. */
export const firstUse = (day: string): Partial<State> => ({
  isLoggedIn: false, accounts: ACCOUNTS.map((row) => ({ ...row, inSetup: null })), setups: [], copies: [], alerts: normal(day).alerts,
})
