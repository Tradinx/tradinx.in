/** What this browser keeps: the starting limits, and a new setup that is not finished. */

import { type Draft, emptyDraft, limitErrors, type Limits, STARTING_LIMITS } from './draft.ts'

const LIMITS_KEY = 'tradinx.startingLimits'
const DRAFT_KEY = 'tradinx.newSetup'

type Fields = Record<string, unknown>
const isFields = (value: unknown): value is Fields => typeof value === 'object' && value !== null

/** Null for what is not there, cannot be read or is of an older version. */
function read<T>(storage: () => Storage, key: string, isRight: (value: unknown) => value is T): T | null {
  try {
    const value: unknown = JSON.parse(storage().getItem(key) ?? 'null')
    return isRight(value) ? value : null
  } catch {
    return null
  }
}

/** False when the browser does not allow it. */
function write(storage: () => Storage, key: string, value: unknown): boolean {
  try {
    storage().setItem(key, JSON.stringify(value))
    return true
  } catch {
    return false
  }
}

const isText = (fields: Fields, names: string[]): boolean => names.every((name) => typeof fields[name] === 'string')
const LIMIT_NAMES = Object.keys(STARTING_LIMITS)
const isLimits = (value: unknown): value is Limits =>
  isFields(value) && isText(value, LIMIT_NAMES) && Object.keys(limitErrors(value as Limits)).length === 0
const isRules = (value: unknown): boolean =>
  isFields(value) && isText(value, LIMIT_NAMES) && Array.isArray(value.segments) && Array.isArray(value.products)
const isFollower = (value: unknown): boolean =>
  isFields(value) && isText(value, ['account']) && isFields(value.size) && isText(value.size, ['by', 'amount']) && isRules(value.rules)
const isTextOrNull = (value: unknown): boolean => value === null || typeof value === 'string'
const isDraft = (value: unknown): value is Draft =>
  isFields(value) && isTextOrNull(value.name) && isTextOrNull(value.lead) && isTextOrNull(value.combineSecs) && isRules(value.rules)
  && Array.isArray(value.followers) && value.followers.every(isFollower)

const forGood = () => localStorage
const forThisTab = () => sessionStorage

export const readLimits = (): Limits => read(forGood, LIMITS_KEY, isLimits) ?? STARTING_LIMITS
export const writeLimits = (limits: Limits): boolean => write(forGood, LIMITS_KEY, limits)

export const readDraft = (): Draft => read(forThisTab, DRAFT_KEY, isDraft) ?? emptyDraft(readLimits())
export const writeDraft = (draft: Draft): boolean => write(forThisTab, DRAFT_KEY, draft)
export const dropDraft = (): boolean => write(forThisTab, DRAFT_KEY, null)
