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

/** Null: no limit. */
export type Limits = {
  maxLots: number | null
  dailyLoss: string | null
  maxDelaySecs: number | null
  maxGapPct: string | null
}

export type Segment = 'options' | 'futures' | 'stocks'
export type Product = 'intraday' | 'carryForward'
export type Kinds = { segments: Segment[]; products: Product[] }
export type Size = { multiplier: string } | { fixedLots: number }

export type FollowerInput = { account: string; size: Size } & Limits & Kinds
/** `combineMs`: so long after a fill of the lead TradinX waits for more, and copies all of them with one order. Null: each order of the lead is copied on its own. */
export type SetupInput = { name: string; lead: string; followers: FollowerInput[]; combineMs: number | null }
/** `version` is that of the setup that was changed here. */
export type SetupChange = SetupInput & { version: string }

export type OpenUnits = {
  account: string
  product: Product
  instrument: string
  name: string
  units: number
  lots: string | null
  isSold: boolean
}

/** `leaving`: everything of it is being exited, and then it stops. */
export type FollowerState = 'on' | 'paused' | 'lossStop' | 'stopped' | 'leaving'
export type Follower = FollowerInput & {
  state: FollowerState
  /** Why it gets no entries, whatever its state is. */
  leftOut: string | null
  pnlToday: string | null
  /** Null: not known. */
  open: OpenUnits[] | null
}

export type ApiError = {
  reason: string
  text: string
  field?: string
  units?: OpenUnits[]
  /** For `doesNotFit`: which numbers it shows. Sent back, it says that the user has seen these. */
  numbers?: string
  /** For `changed` of an alert: the alert as it is now. */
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
  combineMs: number | null
  start: Start
  notLoggedIn: string[]
  version: string
  pricesAt: string | null
  /** Whether the orders of the lead reach TradinX. Without them nothing is copied. A gap of some seconds is `connecting`: what is missed in it is copied afterwards. */
  feed: 'connected' | 'connecting' | 'away'
  /** Accounts whose loss of today does not count, since the setup was turned on. */
  lossNotKept: string[]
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
  leadUnits: number | null
  leadLots: string | null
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
  /** Null: not known. */
  leadOpen: OpenUnits[] | null
  copies: Copy[]
}

/** `stillThere`: the units are not gone after all, so nothing changes. */
export type AlertAct = 'exit' | 'done' | 'stillThere' | 'brokerLogin' | 'cirrusLogin'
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

export type Me = { email: string | null; paperOnly: boolean; isCopying: boolean; brokersUrl: string }
/** `leftOpen` is null when it is not known. */
export type TurnedOff = { leftOpen: OpenUnits[] | null; exitMayBeOut: boolean; entryMayFill: boolean }
export type Deleted = { lossNotKept: string[] }
/** Of a button of an alert. `inDoubt` are units that an earlier exit may have closed. An alert names them. */
export type ActDone = { inDoubt: number }
/** Of "Exit all". `isWaiting`: an order can still fill, and its exit follows only when that is over. */
export type ExitAllDone = ActDone & { isWaiting: boolean }
