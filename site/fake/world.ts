/** The made-up API itself: what it knows, and what each route answers and changes. */

import type { ApiError, Copy, OpenUnits, SetupDetail, TurnedOff } from '../src/api/types.ts'
import { indiaDay } from '../src/format.ts'
import { copiesOf, NEXT_FILL, openUnits } from './data.ts'
import { type Scene, sceneOf, type State } from './scenes.ts'
import { deleteSetup, onSetup, saveSetup, setupAnswer } from './setups.ts'

export type Request = { method: string; path: string; query: URLSearchParams; body: unknown; origin: string | null }
export type Answer = { status: number; body: unknown; headers?: Record<string, string> }
export type Result = { answer: Answer; change?: Partial<State> }

export const answer = (status: number, body: unknown): Answer => ({ status, body })
export const refuse = (status: number, reason: string, text: string, more: Partial<ApiError> = {}): Result => ({
  answer: answer(status, { error: { reason, text, ...more } }),
})
export const holdsCopied = (units: OpenUnits[]): Result =>
  refuse(409, 'holdsCopied', 'Copied units are still open.', { units })

export const turnedOff = (leftOpen: OpenUnits[] | null, { exitMayBeOut, entryMayFill }: Settings): TurnedOff =>
  ({ leftOpen, exitMayBeOut, entryMayFill })

/** What the made-up service does by itself a little later. */
export type Later = (afterMs: number, change: (state: State) => Partial<State>) => void
export type Context = {
  state: State
  later: Later
  settings: Settings
  /** Null when the numbers fit, or when the user has seen that they do not. */
  misfit: (numbersSeen: string | null) => Result | null
}

export type Settings = {
  /** How long turning on and an exit take. */
  workMs: number
  /** How long a copy waits before it is filled. */
  fillMs: number
  /** The next start ends with this. */
  startError: ApiError | null
  /** "Exit now" and "Mark as done" end with this first. */
  alertError: 'doesNotFit' | 'changed' | null
  /** What the account holds then. */
  holds: number
  /** Units that an earlier exit may have closed. */
  inDoubt: number
  /** Turning off finds an entry order that has left already. */
  entryMayFill: boolean
  exitMayBeOut: boolean
}

const PAGE = 100

export class World {
  readonly site: string
  readonly now: () => number
  /** Every request that has arrived, for tests. */
  requests: Request[] = []
  settings: Settings = { workMs: 1500, fillMs: 1200, startError: null, alertError: null, holds: 60, inDoubt: 0, entryMayFill: false, exitMayBeOut: false }
  #state: State
  #dues: { at: number; change: (state: State) => Partial<State> }[] = []

  constructor(site: string, scene: Scene = 'normal', now: () => number = Date.now) {
    this.site = site
    this.now = now
    this.#state = sceneOf(scene, indiaDay(now()))
  }

  get state(): State {
    return this.#state
  }

  get today(): string {
    return indiaDay(this.now())
  }

  show(scene: Scene): void {
    this.set(sceneOf(scene, this.today))
  }

  set(change: Partial<State>): void {
    this.#state = { ...this.#state, ...change }
  }

  /** The lead trades: first the copies wait, then they are done. */
  playFill(): void {
    const setup = this.#state.setups.find((row) => row.state === 'on')
    if (!setup) return
    const id = `n${this.#state.copies.length}`
    const outcomes = setup.followers.map((row) => [row.account, 1, '71.85', 500] as [string, number, string, number])
    const time = new Date(this.now()).toLocaleTimeString('en-GB', { timeZone: 'Asia/Kolkata' })
    const done = copiesOf(setup.id, { ...NEXT_FILL, id, time, outcomes }, this.today)
    const waiting = done.map((row): Copy => ({ ...row, state: 'waiting', filledUnits: 0, price: null, delayMs: null }))
    this.set({ copies: [...waiting, ...this.#state.copies] })
    this.#later(this.settings.fillMs, (state) => ({
      copies: state.copies.map((row) => done.find((copy) => copy.id === row.id) ?? row),
      setups: state.setups.map((row) => (row.id === setup.id ? withFill(row) : row)),
    }))
  }

  #later: Later = (afterMs, change) => {
    this.#dues = [...this.#dues, { at: this.now() + afterMs, change }]
  }

  #catchUp(): void {
    const due = this.#dues.filter((row) => row.at <= this.now())
    this.#dues = this.#dues.filter((row) => row.at > this.now())
    for (const row of due) this.set(row.change(this.#state))
  }

  async handle(request: Request): Promise<Answer> {
    this.requests = [...this.requests, request]
    if (this.#state.delayMs) await new Promise((done) => setTimeout(done, this.#state.delayMs))
    this.#catchUp()
    const { answer: reply, change } = this.#route(request)
    if (change) this.set(change)
    return reply
  }

  #route(request: Request): Result {
    const { method, path, origin } = request
    if (method !== 'GET' && origin !== this.site) return refuse(403, 'wrongOrigin', 'This came from another website.')
    if (!this.#state.isLoggedIn) return refuse(401, 'notLoggedIn', 'Log in first.')
    const context: Context = { state: this.#state, later: this.#later, settings: this.settings, misfit: this.#misfit }
    const [, area = '', id = '', act = '', account = '', accountAct = ''] = path.split('/').map(decodeURIComponent)
    const route = `${method} ${[area, id && '*', act, account && '*', accountAct].filter(Boolean).join('/')}`
    const answers: Record<string, () => Result> = {
      'POST auth/*': () => ({ answer: answer(204, null), change: { isLoggedIn: false } }),
      'GET me': () => ok({ email: null, paperOnly: this.#state.paperOnly, isCopying: this.#state.isCopying, brokersUrl: 'https://cirrus.example/brokers' }),
      'GET accounts': () => ok(this.#state.accounts),
      'GET setups': () => ok(this.#state.setups.map(setupAnswer)),
      'GET setups/*': () => this.#detail(id),
      'GET copies': () => ok(page(this.#state.copies, request.query, this.today)),
      'GET alerts': () => ok(this.#state.alerts),
      'POST setups': () => saveSetup(context, null, request.body),
      'PUT setups/*': () => saveSetup(context, id, request.body),
      'DELETE setups/*': () => deleteSetup(context, id, request.body),
      [`POST setups/*/${act}`]: () => onSetup(context, id, act, request.body),
      [`POST setups/*/followers/*/${accountAct}`]: () => onSetup(context, id, accountAct, request.body, account),
      'POST alerts/*/exit': () => this.#exitAlert(id, request.body),
      'POST alerts/*/done': () => this.#doneAlert(id, request.body),
      'POST logout-everywhere': () => ({ answer: answer(200, {}), change: { isLoggedIn: false } }),
      'POST disconnect': () => this.#disconnect(request.body),
    }
    return answers[route]?.() ?? refuse(404, 'notFound', 'There is no such thing.')
  }

  #detail(id: string): Result {
    const setup = this.#state.setups.find((row) => row.id === id)
    if (!setup) return refuse(404, 'notFound', 'There is no such setup.')
    return ok({ ...setup, copies: this.#state.copies.filter((row) => row.setup === id).slice(0, 50) })
  }

  #exitAlert(id: string, body: unknown): Result {
    const refusal = this.#refuseAlert(id, body)
    if (refusal) return refusal
    this.#later(this.settings.workMs, (state) => ({ alerts: state.alerts.filter((row) => row.id !== id) }))
    return { answer: answer(202, { inDoubt: this.settings.inDoubt }) }
  }

  #doneAlert(id: string, body: unknown): Result {
    return this.#refuseAlert(id, body)
      ?? { answer: answer(200, { inDoubt: 0 }), change: { alerts: this.#state.alerts.filter((row) => row.id !== id) } }
  }

  /** Null when the user has seen what is true now. */
  #refuseAlert(id: string, body: unknown): Result | null {
    const { seen, numbersSeen } = body as { seen: string; numbersSeen: string | null }
    const alert = this.#state.alerts.find((row) => row.id === id)
    if (!alert) return refuse(404, 'notFound', 'This alert is closed already.')
    if (this.settings.alertError === 'changed') {
      const next = { ...alert, seen: `${alert.id}-2`, text: 'Now 2 lots are open in Upstox 7734.' }
      this.settings = { ...this.settings, alertError: null }
      const error = { reason: 'changed', text: 'This alert has changed. Read it again.', alert: next }
      return { answer: answer(409, { error }), change: { alerts: this.#state.alerts.map((row) => (row.id === id ? next : row)) } }
    }
    if (seen !== alert.seen) return refuse(409, 'changed', 'This alert has changed. Read it again.', { alert })
    return this.#misfit(numbersSeen)
  }

  #misfit = (numbersSeen: string | null): Result | null => {
    if (this.settings.alertError !== 'doesNotFit' || numbersSeen === `holds ${this.settings.holds}`) return null
    const units = [openUnits('upstox', { id: 'NFO:45003', name: 'BANKNIFTY 29 Dec 59500 CE', lot: 30 }, 2)]
    return refuse(409, 'doesNotFit', `The account holds ${this.settings.holds} units, but without these units it should hold 30.`, { units, numbers: `holds ${this.settings.holds}` })
  }

  #disconnect(body: unknown): Result {
    const open = this.#state.setups.flatMap((row) => row.followers.flatMap((one) => one.open ?? []))
    const isKnown = this.#state.setups.every((row) => row.followers.every((one) => one.open !== null))
    if ((!isKnown || open.length > 0) && !(body as { leaveOpen: boolean }).leaveOpen) return holdsCopied(open)
    return { answer: answer(200, turnedOff(isKnown ? open : null, this.settings)), change: { isLoggedIn: false } }
  }
}

const ok = (body: unknown): Result => ({ answer: answer(200, body) })

/** There is no price for what was just bought, so the result is not known. */
function withFill(setup: SetupDetail): SetupDetail {
  const { instrument } = NEXT_FILL
  const followers = setup.followers.map((row) => ({
    ...row, pnlToday: null, open: [...(row.open ?? []), openUnits(row.account, instrument, 1)],
  }))
  return { ...setup, followers, leadOpen: [...(setup.leadOpen ?? []), openUnits(setup.lead ?? '', instrument, 1)] }
}

function page(copies: Copy[], query: URLSearchParams, today: string): { rows: Copy[]; next: string | null } {
  const day = query.get('day') ?? today
  const fits = (name: 'setup' | 'account' | 'state') => (row: Copy) => !query.get(name) || row[name] === query.get(name)
  const all = copies
    .filter((row) => indiaDay(Date.parse(row.at)) === day)
    .filter(fits('setup')).filter(fits('account')).filter(fits('state'))
  const start = query.get('before') ? all.findIndex((row) => row.id === query.get('before')) + 1 : 0
  const rows = all.slice(start, start + PAGE)
  return { rows, next: start + PAGE < all.length ? (rows.at(-1)?.id ?? null) : null }
}
