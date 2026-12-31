import { expect, test } from 'vitest'
import { ACCOUNTS, mainSetup } from '../fake/data.ts'
import type { Account } from './api/types.ts'
import {
  commonRules, draftOf, errorsOf, followerDraft, inputOf, isCombineOk, isSizeOk, previewLots, STARTING_LIMITS, startingRules, toInput, whyNotFollower, whyNotLead, withFollower,
} from './draft.ts'

const setups = [{ id: 'main', name: 'Index options' }]
const account = (id: string, change: Partial<Account> = {}): Account => ({ ...ACCOUNTS.find((row) => row.id === id)!, ...change })
const rules = startingRules({ maxLots: '20', dailyLoss: '10000', maxDelaySecs: '10', maxGapPct: '1' })

test('the preview rounds down to whole lots as the service does', () => {
  expect(previewLots({ by: 'multiplier', amount: '0.5' })).toBe(1)
  expect(previewLots({ by: 'multiplier', amount: '0.4' })).toBe(0)
  expect(previewLots({ by: 'multiplier', amount: '1.5' })).toBe(3)
  expect(previewLots({ by: 'fixedLots', amount: '3' })).toBe(3)
})

test('sizes and limits must be numbers above 0', () => {
  expect(isSizeOk({ by: 'multiplier', amount: '0.0' })).toBe(false)
  expect(isSizeOk({ by: 'fixedLots', amount: '1.5' })).toBe(false)
  expect(isSizeOk({ by: 'multiplier', amount: '' })).toBe(false)
  expect(errorsOf(rules)).toEqual({})
  const bad = errorsOf({ ...rules, maxLots: '0', dailyLoss: '-5', maxDelaySecs: '1.5', maxGapPct: '10.1', segments: [], products: [] })
  expect(Object.keys(bad).sort()).toEqual(['dailyLoss', 'maxDelaySecs', 'maxGapPct', 'maxLots', 'products', 'segments'])
})

test('no limit is set until somebody types one', () => {
  expect(Object.values(STARTING_LIMITS)).toEqual(['', '', '', ''])
})

test('orders are combined for a tenth of a second to five seconds', () => {
  for (const right of [null, '0.1', '0.5', '0.125', '5', '5.000']) expect(isCombineOk(right)).toBe(true)
  for (const wrong of ['', '0', '0.09', '0.1234', '5.001', '-1', '.', 'x', '1e0']) expect(isCombineOk(wrong)).toBe(false)
})

test('the time goes to the service in milliseconds and back', () => {
  const setup = { ...mainSetup('2026-12-24'), combineMs: 290 }
  expect(draftOf(setup, rules).combineSecs).toBe('0.29')
  expect(toInput(draftOf(setup, rules), 'x').combineMs).toBe(290)
  expect(inputOf(setup).combineMs).toBe(290)
})

test('an empty limit is no limit, all the way to the service and back', () => {
  const none = { ...rules, maxLots: '', dailyLoss: '', maxDelaySecs: '', maxGapPct: '' }
  expect(errorsOf(none)).toEqual({})
  const draft = draftOf(mainSetup('2026-12-24'), rules)
  const input = toInput({ ...draft, followers: draft.followers.map((row) => ({ ...row, rules: none })) }, 'x')
  expect(input.followers[0]).toMatchObject({ maxLots: null, dailyLoss: null, maxDelaySecs: null, maxGapPct: null })
  expect(followerDraft(input.followers[0]!).rules).toEqual(none)
})

test('a saved setup goes through a draft without a change', () => {
  const setup = mainSetup('2026-12-24')
  expect(toInput(draftOf(setup, rules), 'x')).toEqual(inputOf(setup))
  expect(inputOf(setup).followers[0]).not.toHaveProperty('pnlToday')
})

test('limits that differ are never taken for the same', () => {
  const draft = draftOf(mainSetup('2026-12-24'), rules)
  expect(commonRules(draft.followers)).toEqual({ ...rules })
  const [first, ...rest] = draft.followers
  expect(commonRules([{ ...first!, rules: { ...rules, maxLots: '1' } }, ...rest])).toBeNull()
  expect(commonRules([])).toBeNull()
})

test('a new follower gets the limits that all others have', () => {
  const draft = draftOf(mainSetup('2026-12-24'), rules)
  const low = { ...draft, followers: draft.followers.map((row) => ({ ...row, rules: { ...row.rules, maxLots: '3' } })) }
  expect(withFollower(low, 'dhan2', true).followers.at(-1)).toMatchObject({ account: 'dhan2', rules: { maxLots: '3' } })
  expect(withFollower(low, 'dhan', false).followers).toHaveLength(3)
})

test('a follower that was saved comes back as it was', () => {
  const draft = draftOf(mainSetup('2026-12-24'), rules)
  const out = withFollower(draft, 'upstox', false, draft.followers)
  expect(withFollower(out, 'upstox', true, draft.followers).followers.at(-1)).toEqual(draft.followers[1])
})

test('why an account cannot lead', () => {
  expect(whyNotLead(account('kotak'), setups)).toBeNull()
  expect(whyNotLead(account('angel'), setups)).toBe('Log in at the broker first')
  expect(whyNotLead(account('fyers'), setups)).toContain('Can only be a follower')
  expect(whyNotLead(account('dhan'), setups)).toBe('Already in Index options')
  expect(whyNotLead(account('dhan', { inSetup: 'other' }), setups)).toBe('Already in another setup')
})

test('why an account cannot follow, and those of the setup itself always can', () => {
  expect(whyNotFollower(account('kotak'), setups, null)).toBeNull()
  expect(whyNotFollower(account('kotak', { notAFollower: 'It is not a paper account' }), setups, null)).toBe('It is not a paper account')
  expect(whyNotFollower(account('dhan'), setups, null)).toBe('Already in Index options')
  expect(whyNotFollower(account('dhan', { isLoggedIn: false }), setups, 'main')).toBeNull()
})
