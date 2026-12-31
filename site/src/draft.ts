/** A setup while it is typed in. Numbers stay as they were typed until they are sent. */

import type { Account, Follower, FollowerInput, Kinds, Setup, SetupInput, Size } from './api/types.ts'
import { add, floor, isAbove, isDecimal, multiply } from './decimal.ts'

/** Empty: no limit. */
export type Limits = { maxLots: string; dailyLoss: string; maxDelaySecs: string; maxGapPct: string }
export type LimitName = keyof Limits
export type Rules = Limits & Kinds
export type SizeDraft = { by: 'multiplier' | 'fixedLots'; amount: string }
export type FollowerDraft = { account: string; size: SizeDraft; rules: Rules }
export type Draft = {
  /** Null while nobody has typed one. */
  name: string | null
  lead: string | null
  followers: FollowerDraft[]
  /** For followers that are added. */
  rules: Rules
  /** Seconds. Null: orders of the lead are not combined. */
  combineSecs: string | null
}

export const PREVIEW_LOTS = 2
export const LONGEST_NAME = 40
const HIGHEST_GAP = '10'
const WHOLE = /^\d{1,6}$/
const MOST_DIGITS = 12

export const STARTING_LIMITS: Limits = { maxLots: '', dailyLoss: '', maxDelaySecs: '', maxGapPct: '' }
export const RECOMMENDED_COMBINE_SECS = '0.5'
export const COMBINE_SECS = { shortest: '0.1', longest: '5' }
const SECOND_MS = 1000
export const START_SIZE: SizeDraft = { by: 'multiplier', amount: '1' }
export const startingRules = (limits: Limits): Rules => ({ ...limits, segments: ['options', 'futures'], products: ['intraday', 'carryForward'] })
export const emptyDraft = (limits: Limits): Draft => ({ name: null, lead: null, followers: [], rules: startingRules(limits), combineSecs: null })

const isPositive = (text: string): boolean => isDecimal(text) && text.length <= MOST_DIGITS && isAbove(text, '0')
const isWhole = (text: string): boolean => WHOLE.test(text) && Number(text) > 0

export const isSizeOk = ({ by, amount }: SizeDraft): boolean => (by === 'fixedLots' ? isWhole(amount) : isPositive(amount))

/** Milliseconds are the smallest part that the service knows. */
const IN_MS = /^\d+(\.\d{1,3})?$/
export const isCombineOk = (secs: string | null): boolean =>
  secs === null || (IN_MS.test(secs) && !isAbove(COMBINE_SECS.shortest, secs) && !isAbove(secs, COMBINE_SECS.longest))

export type RuleErrors = Partial<Record<keyof Rules, string>>

const NOT_WHOLE = 'A whole number above 0, or empty'
const NOT_POSITIVE = 'A number above 0, or empty'
const NONE_CHOSEN = 'Choose at least one'

export function limitErrors({ maxLots, dailyLoss, maxDelaySecs, maxGapPct }: Limits): RuleErrors {
  const isGapOk = (gap: string) => isPositive(gap) && !isAbove(gap, HIGHEST_GAP)
  const isRight = (text: string, isOk: (text: string) => boolean) => text === '' || isOk(text)
  return {
    ...(isRight(maxLots, isWhole) ? {} : { maxLots: NOT_WHOLE }),
    ...(isRight(dailyLoss, isPositive) ? {} : { dailyLoss: NOT_POSITIVE }),
    ...(isRight(maxDelaySecs, isWhole) ? {} : { maxDelaySecs: NOT_WHOLE }),
    ...(isRight(maxGapPct, isGapOk) ? {} : { maxGapPct: `Above 0 and at most ${HIGHEST_GAP}, or empty` }),
  }
}

export const errorsOf = (rules: Rules): RuleErrors => ({
  ...limitErrors(rules),
  ...(rules.segments.length > 0 ? {} : { segments: NONE_CHOSEN }),
  ...(rules.products.length > 0 ? {} : { products: NONE_CHOSEN }),
})
export const areRulesOk = (rules: Rules): boolean => Object.keys(errorsOf(rules)).length === 0

/** What this account buys when the lead buys `PREVIEW_LOTS`. */
export function previewLots(size: SizeDraft): number {
  if (!isSizeOk(size)) return 0
  return size.by === 'fixedLots' ? Number(size.amount) : Number(floor(multiply(size.amount, String(PREVIEW_LOTS))))
}

const sizeDraft = (size: Size): SizeDraft =>
  'fixedLots' in size ? { by: 'fixedLots', amount: String(size.fixedLots) } : { by: 'multiplier', amount: add(size.multiplier, '0') }

const typed = (limit: number | string | null): string => String(limit ?? '')
const numberOf = (text: string): number | null => (text === '' ? null : Number(text))
const amountOf = (text: string): string | null => (text === '' ? null : text)

export const followerDraft = ({ account, size, ...row }: FollowerInput): FollowerDraft => ({
  account,
  size: sizeDraft(size),
  rules: {
    maxLots: typed(row.maxLots), dailyLoss: typed(row.dailyLoss), maxDelaySecs: typed(row.maxDelaySecs), maxGapPct: typed(row.maxGapPct),
    segments: row.segments, products: row.products,
  },
})

type Saved = Pick<Setup, 'name' | 'lead' | 'followers' | 'combineMs'>
export const draftOf = (setup: Saved, rules: Rules): Draft => ({
  name: setup.name, lead: setup.lead, followers: setup.followers.map(followerDraft), rules,
  combineSecs: setup.combineMs === null ? null : String(setup.combineMs / SECOND_MS),
})

export const followerInput = ({ account, size, rules }: FollowerDraft): FollowerInput => ({
  account,
  size: size.by === 'fixedLots' ? { fixedLots: Number(size.amount) } : { multiplier: size.amount },
  maxLots: numberOf(rules.maxLots), dailyLoss: amountOf(rules.dailyLoss), maxDelaySecs: numberOf(rules.maxDelaySecs), maxGapPct: amountOf(rules.maxGapPct),
  segments: rules.segments, products: rules.products,
})

export const toInput = (draft: Draft, name: string): SetupInput => ({
  name: draft.name?.trim() || name, lead: draft.lead ?? '', followers: draft.followers.map(followerInput),
  combineMs: draft.combineSecs === null ? null : Math.round(Number(draft.combineSecs) * SECOND_MS),
})

/** Only what a change may say, without results and states. */
const inputOfFollower = ({ state: _state, leftOut: _leftOut, pnlToday: _pnl, open: _open, ...input }: Follower): FollowerInput => input
export const inputOf = ({ name, lead, followers, combineMs }: Saved): SetupInput => ({
  name, lead: lead ?? '', followers: followers.map(inputOfFollower), combineMs,
})

const isEqual = (a: Rules, b: Rules): boolean => {
  const names: LimitName[] = ['maxLots', 'dailyLoss', 'maxDelaySecs', 'maxGapPct']
  const isSameList = (x: string[], y: string[]) => [...x].sort().join() === [...y].sort().join()
  return names.every((name) => a[name] === b[name]) && isSameList(a.segments, b.segments) && isSameList(a.products, b.products)
}

/** The rules that all of them have. Null when they differ, or without any follower. */
export function commonRules(followers: FollowerDraft[]): Rules | null {
  const [first, ...rest] = followers
  return first && rest.every((row) => isEqual(row.rules, first.rules)) ? first.rules : null
}

/** One that is in `saved` comes back as it was there. */
export function withFollower(draft: Draft, account: string, isIn: boolean, saved: FollowerDraft[] = []): Draft {
  if (!isIn) return { ...draft, followers: draft.followers.filter((row) => row.account !== account) }
  const rules = commonRules(draft.followers) ?? draft.rules
  const follower = saved.find((row) => row.account === account) ?? { account, size: START_SIZE, rules }
  return { ...draft, followers: [...draft.followers, follower] }
}

/** An account that is gone from Cirrus could not be unticked. */
export const withoutGone = (draft: Draft, accounts: Account[]): Draft => ({
  ...draft, followers: draft.followers.filter((row) => accounts.some((one) => one.id === row.account)),
})

type Named = Pick<Setup, 'id' | 'name'>
const NO_LOGIN = 'Log in at the broker first'
const usedIn = (account: Account, setups: Named[]): string | null => {
  if (account.inSetup === null) return null
  return `Already in ${setups.find((row) => row.id === account.inSetup)?.name ?? 'another setup'}`
}

/** Null when it can. */
export function whyNotLead(account: Account, setups: Named[]): string | null {
  if (!account.isLoggedIn) return NO_LOGIN
  if (!account.canLead) return account.notALead ?? 'Can only be a follower'
  return usedIn(account, setups) ?? account.notALead
}

/** `own` is the setup that is changed. Its accounts can stay. */
export function whyNotFollower(account: Account, setups: Named[], own: string | null): string | null {
  if (own !== null && account.inSetup === own) return null
  if (!account.isLoggedIn) return NO_LOGIN
  return usedIn(account, setups) ?? account.notAFollower
}
