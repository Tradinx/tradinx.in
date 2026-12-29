/** What the API answers. Times are RFC 3339 in UTC, money and prices are decimal strings. */

export type Account = {
  id: string
  broker: string
  name: string
  tail: string
  isPaper: boolean
  isLoggedIn: boolean
  canLead: boolean
  notALead: string | null
  notAFollower: string | null
  inSetup: string | null
}

export type Limits = {
  maxLots: number
  dailyLoss: string
  maxDelaySecs: number
  maxGapPct: string
}

export type Segment = 'options' | 'futures' | 'stocks'
export type Product = 'intraday' | 'carryForward'
export type Kinds = { segments: Segment[]; products: Product[] }
export type Size = { multiplier: string } | { fixedLots: number }

export type FollowerInput = { account: string; size: Size } & Limits & Kinds
export type SetupInput = { name: string; lead: string; followers: FollowerInput[] }

export type OpenUnits = {
  account: string
  instrument: string
  name: string
  units: number
  lots: string | null
  isSold: boolean
}

export type FollowerState = 'on' | 'paused' | 'lossStop' | 'stopped'
export type Follower = FollowerInput & {
  state: FollowerState
  /** Why it gets no entries, whatever its state is. */
  leftOut: string | null
  pnlToday: string | null
  open: OpenUnits[]
}

export type ApiError = {
  reason: string
  text: string
  field?: string
  units?: OpenUnits[]
  /** For `changed`: the alert as it is now. */
  alert?: Alert
}

/** Null: none, or it worked. */
export type Start = { state: 'underWay' } | { state: 'failed'; error: ApiError } | null

export type SetupState = 'off' | 'on' | 'paused' | 'beingTurnedOff' | 'unreadable'
export type Setup = {
  id: string
  name: string
  state: SetupState
  lead: string | null
  followers: Follower[]
  start: Start
  notLoggedIn: string[]
}

export type CopyState = 'waiting' | 'copied' | 'partlyCopied' | 'skipped' | 'rejected' | 'notKnown'
export type Copy = {
  id: string
  at: string
  setup: string
  account: string
  isEntry: boolean
  side: 'buy' | 'sell'
  instrument: string
  name: string
  units: number
  lots: string | null
  filledUnits: number
  price: string | null
  leadPrice: string | null
  delayMs: number | null
  state: CopyState
  reason: string | null
  text: string | null
  /** The same for all copies of one fill of the lead. */
  leadFill: string
}
export type CopyPage = { rows: Copy[]; next: string | null }

export type SetupDetail = Setup & {
  leadPnl: string | null
  leadOpen: OpenUnits[]
  feed: 'connected' | 'away'
  pricesAt: string | null
  copies: Copy[]
}

export type AlertAct = 'exit' | 'done' | 'brokerLogin' | 'cirrusLogin'
export type Alert = {
  id: string
  /** Which version of the alert the user has read. */
  seen: string
  kind: string
  isUrgent: boolean
  title: string
  text: string
  setup: string | null
  account: string | null
  since: string
  at: string
  can: AlertAct[]
}

export type Me = { email: string | null; paperOnly: boolean; isCopying: boolean }
export type TurnedOff = { leftOpen: OpenUnits[]; exitMayBeOut: boolean }
export type Deleted = { lossNotKept: string[] }
