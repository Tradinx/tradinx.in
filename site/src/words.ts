/** All words for the states, reasons and kinds of the API. */

import type { Copy, CopyState, Follower, FollowerState, Product, Segment, Setup, SetupState, Size, ExitAllDone } from './api/types.ts'
import { add } from './decimal.ts'
import { lotsText } from './format.ts'

export type Tone = 'ok' | 'warn' | 'bad' | 'mute'
export type TagWords = { tone: Tone; text: string }

export const NOT_KNOWN = 'Not known'

/** A newer API may send a name that this site does not know yet. */
const lookUp = <T>(table: Record<string, T>, name: string | null): T | undefined =>
  name !== null && Object.hasOwn(table, name) ? table[name] : undefined

const UNKNOWN_TAG: TagWords = { tone: 'bad', text: NOT_KNOWN }

const SETUP_TAGS: Record<SetupState, TagWords> = {
  on: { tone: 'ok', text: 'On' },
  paused: { tone: 'warn', text: 'Paused' },
  off: { tone: 'mute', text: 'Off' },
  beingTurnedOff: { tone: 'warn', text: 'Being turned off' },
  unreadable: { tone: 'bad', text: 'Cannot be read' },
}

const FOLLOWER_TAGS: Record<FollowerState, TagWords> = {
  on: { tone: 'ok', text: 'Copying' },
  paused: { tone: 'warn', text: 'Paused' },
  lossStop: { tone: 'warn', text: 'Paused until tomorrow' },
  stopped: { tone: 'mute', text: 'Stopped' },
  leaving: { tone: 'warn', text: 'Exiting, then stops' },
}

const COPY_TAGS: Record<CopyState, TagWords> = {
  copied: { tone: 'ok', text: 'Copied' },
  skipped: { tone: 'warn', text: 'Skipped' },
  rejected: { tone: 'bad', text: 'Rejected' },
  partlyCopied: { tone: 'warn', text: 'Partly copied' },
  waiting: { tone: 'mute', text: 'Waiting' },
  notKnown: UNKNOWN_TAG,
}
export const COPY_STATES = Object.keys(COPY_TAGS) as CopyState[]
export const isCopyState = (text: string | null): text is CopyState => text !== null && Object.hasOwn(COPY_TAGS, text)

const NOT_COPYING: TagWords = { tone: 'warn', text: 'Not copying' }

type SetupNow = Pick<Setup, 'state' | 'start' | 'feed'>

/** On or paused, but what the lead does does not reach TradinX: not even exits are copied. */
export const isCutOff = ({ state, feed }: Pick<Setup, 'state' | 'feed'>): boolean =>
  (state === 'on' || state === 'paused') && feed === 'away'

export function setupTag(setup: SetupNow): TagWords {
  if (setup.start?.state === 'underWay') return { tone: 'warn', text: 'Turning on' }
  if (isCutOff(setup)) return NOT_COPYING
  return lookUp(SETUP_TAGS, setup.state) ?? UNKNOWN_TAG
}

/** `needsLogin`: not even exits are copied there. */
export function followerTag(follower: Pick<Follower, 'state' | 'leftOut'>, setup: SetupNow, needsLogin: boolean): TagWords {
  const own = lookUp(FOLLOWER_TAGS, follower.state) ?? UNKNOWN_TAG
  const { state } = setup
  const isRunning = (state === 'on' || state === 'paused') && follower.state !== 'stopped'
  const isLeftOut = state === 'on' && follower.state === 'on' && follower.leftOut !== null
  if (isRunning && (needsLogin || isCutOff(setup) || isLeftOut)) return NOT_COPYING
  if (state === 'on') return own
  if (state === 'paused') return follower.state === 'on' ? FOLLOWER_TAGS.paused : own
  return setupTag({ ...setup, start: null })
}

export const copyTag = (state: CopyState): TagWords => lookUp(COPY_TAGS, state) ?? UNKNOWN_TAG

const SKIP_REASONS: Record<string, string> = {
  setupPaused: 'The setup was paused or off',
  followerPaused: 'This account was paused',
  followerStopped: 'This account was stopped',
  loginNeeded: 'The account was not logged in at its broker',
  segmentOff: 'You chose not to copy this kind of trade',
  productOff: 'You chose not to copy this order type',
  productNotSupported: 'This order type was not supported. Broker funding (MTF) still is not',
  tooLate: 'Later than your limit',
  marketClosed: 'The market was closed. An account with real money can only trade while it is open',
  noPrice: 'The price of the lead is not known',
  priceMoved: 'The price moved too far before the order filled',
  holdsOtherSide: 'The account showed units on the other side',
  maxLots: 'Too many lots would be open',
  dailyLoss: 'The daily loss stop was hit',
  belowOneLot: 'Less than one lot',
  dayUnreadable: 'Nobody knows what this account has lost today',
  leadPositionUnclear: 'The lead does not hold what its orders say. An alert asks you about it',
  coverMissed: 'The bought option that limits the loss of this sold one was not copied here',
  alreadyFlat: 'Nothing to exit, no copied position here',
  positionTurned: 'The account holds the other side, and not from copying',
  turnedOnAgain: 'The setup was turned on again meanwhile',
  closedBefore: 'The units were closed before',
  onlyPaper: 'Only paper accounts get copies here',
}
/** What an entry ran into after a part of it had filled. */
const PARTLY_REASONS: Record<string, string> = { priceMoved: 'Price moved before the rest filled' }
/** Skips by which nothing was missed. */
const NOTHING_TO_DO = new Set(['alreadyFlat', 'closedBefore'])

export function copyWhy({ state, reason, text }: Pick<Copy, 'state' | 'reason' | 'text'>): string {
  const partly = state === 'partlyCopied' ? lookUp(PARTLY_REASONS, reason) : undefined
  const known = partly ?? lookUp(SKIP_REASONS, reason) ?? text
  if (known) return known
  if (state === 'notKnown') return 'Nobody answered what became of this order'
  return reason !== null || state === 'skipped' || state === 'rejected' ? 'No reason was given' : ''
}

export const isMissed = ({ state, reason }: Pick<Copy, 'state' | 'reason'>): boolean =>
  (state === 'skipped' || state === 'rejected') && !(reason !== null && NOTHING_TO_DO.has(reason))

export const SEGMENTS: [Segment, string][] = [['options', 'Options'], ['futures', 'Futures'], ['stocks', 'Stocks']]
export const PRODUCTS: [Product, string][] = [['intraday', 'Intraday'], ['carryForward', 'Carry forward']]

export const sizeText = (size: Size): string =>
  'fixedLots' in size ? `${lotsText(size.fixedLots)} each time` : `${add(size.multiplier, '0')}x the lead`

export const sideText = (side: Copy['side']): string => (side === 'buy' ? 'Buy' : 'Sell')

const CHECK_FIRST = 'Do this only after you checked the position in your broker’s app.'
/** What "Mark as done" changes, by the kind of the alert. */
const DONE_TEXTS: Record<string, string> = {
  unknownResult: `${CHECK_FIRST} TradinX stops looking for the order and will not exit these units.`,
  exitNeeded: `${CHECK_FIRST} TradinX counts these units as gone and will not exit them.`,
  lateFillNotExited: `${CHECK_FIRST} TradinX counts these units as gone and will not exit them.`,
  leftBehind: `${CHECK_FIRST} TradinX does not know these units any more and will not exit them.`,
  heldFewer: `${CHECK_FIRST} The missing units are not counted any more, and TradinX will not exit them.`,
  closedElsewhere: 'TradinX does not count these units any more. If you closed them yourself, there is nothing else to do.',
  exitedTooMuch: `${CHECK_FIRST} If the alert says that units still count as held, they count as gone after this.`,
  entryLeftOut: 'Nothing is sent. As long as the account shows these units, no entry on the other side is copied to it.',
  positionChanged: 'Compare the followers with the lead first. TradinX then goes on from what the lead holds now.',
}
export const STILL_THERE_TEXT = `${CHECK_FIRST} The units go on counting as copied, and are exited with the lead.`
export const doneText = (kind: string): string => lookUp(DONE_TEXTS, kind) ?? CHECK_FIRST

/** Nobody knows what became of them, and an exit for them could close units of the user. */
export const withDoubt = (text: string, inDoubt: number): string =>
  inDoubt === 0 ? text : `${text} An earlier exit may have closed ${inDoubt} more. Look at the alerts for them.`

export const exitAllText = ({ inDoubt, isWaiting }: ExitAllDone): string => withDoubt(isWaiting
  ? 'Copying to this account stops. Not everything can be exited yet: TradinX goes on by itself until the account says "Stopped".'
  : 'The exit is on its way. Copying to this account stops.', inDoubt)
