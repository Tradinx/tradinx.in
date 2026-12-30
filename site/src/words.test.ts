import { expect, test } from 'vitest'
import type { Copy, Follower } from './api/types.ts'
import { copyTag, copyWhy, doneText, exitAllText, followerTag, isMissed, setupTag, sizeText, withDoubt } from './words.ts'

const copy = { state: 'skipped', reason: 'maxLots', text: null } as Copy

const ON = { state: 'on', start: null, feed: 'connected' } as const
const PAUSED = { ...ON, state: 'paused' } as const

test('a known reason has our words', () => {
  expect(copyWhy(copy)).toBe('Too many lots would be open')
  expect(copyWhy({ ...copy, reason: 'priceMoved', state: 'partlyCopied' })).toBe('Price moved before the rest filled')
})

test('an unknown reason shows the text of the server', () => {
  expect(copyWhy({ ...copy, reason: 'moonPhase', text: 'The moon was full.' })).toBe('The moon was full.')
  expect(copyWhy({ ...copy, reason: 'toString', text: 'Not a reason.' })).toBe('Not a reason.')
  expect(copyWhy({ ...copy, reason: 'moonPhase' })).toBe('No reason was given')
})

test('the words of the broker are kept', () => {
  expect(copyWhy({ ...copy, state: 'rejected', reason: null, text: 'Not enough margin' })).toBe('Not enough margin')
})

test('a copy without a problem says nothing, and one without an answer says so', () => {
  expect(copyWhy({ ...copy, state: 'copied', reason: null })).toBe('')
  expect(copyWhy({ ...copy, state: 'notKnown', reason: null })).toBe('Nobody answered what became of this order')
})

test('a state that the site does not know is never shown as a good one', () => {
  expect(copyTag('exploded' as Copy['state'])).toEqual({ tone: 'bad', text: 'Not known' })
  expect(setupTag({ ...ON, state: 'exploded' as never })).toEqual({ tone: 'bad', text: 'Not known' })
})

test('an exit with nothing to exit is not counted as missed', () => {
  expect(isMissed(copy)).toBe(true)
  expect(isMissed({ ...copy, reason: 'alreadyFlat' })).toBe(false)
  expect(isMissed({ ...copy, state: 'copied', reason: null })).toBe(false)
})

test('a follower shows what counts for it now, so the setup comes first', () => {
  const follower = { state: 'on', leftOut: null } as Follower
  expect(followerTag(follower, ON, false).text).toBe('Copying')
  expect(followerTag(follower, PAUSED, false).text).toBe('Paused')
  expect(followerTag({ ...follower, state: 'stopped' }, PAUSED, true).text).toBe('Stopped')
  expect(followerTag(follower, PAUSED, true).text).toBe('Not copying')
  expect(followerTag(follower, { ...ON, state: 'off' }, true).text).toBe('Off')
  expect(followerTag(follower, { ...ON, state: 'unreadable' }, false).text).toBe('Cannot be read')
})

test('without the orders of the lead nothing looks as if it were copied', () => {
  const follower = { state: 'on', leftOut: null } as Follower
  for (const setup of [ON, PAUSED]) {
    const away = { ...setup, feed: 'away' as const }
    expect(setupTag(away).text).toBe('Not copying')
    expect(followerTag(follower, away, false).text).toBe('Not copying')
    expect(followerTag({ ...follower, state: 'stopped' }, away, false).text).toBe('Stopped')
  }
  expect(setupTag({ ...ON, state: 'off', feed: 'away' }).text).toBe('Off')
  expect(setupTag({ ...ON, state: 'beingTurnedOff', feed: 'away' }).text).toBe('Being turned off')
})

test('a start that is under way is shown as such', () => {
  expect(setupTag({ ...ON, state: 'off', start: { state: 'underWay' }, feed: 'away' })).toEqual({ tone: 'warn', text: 'Turning on' })
})

test('sizes', () => {
  expect(sizeText({ multiplier: '0.50' })).toBe('0.5x the lead')
  expect(sizeText({ fixedLots: 1 })).toBe('1 lot each time')
})

test('what the service can say has words of its own', () => {
  for (const reason of ['coverMissed', 'leadPositionUnclear']) expect(copyWhy({ ...copy, reason })).not.toBe('No reason was given')
  expect(doneText('closedElsewhere')).toMatch(/nothing else to do/)
  expect(doneText('entryLeftOut')).toMatch(/no entry on the other side is copied/)
  expect(doneText('heldFewer')).toMatch(/not counted any more/)
  expect(followerTag({ state: 'leaving', leftOut: null }, ON, false).text).toBe('Exiting, then stops')
})

test('units in doubt are named only when there are some', () => {
  expect(withDoubt('Done.', 0)).toBe('Done.')
  expect(withDoubt('Done.', 75)).toMatch(/^Done\. .* 75 more/)
})

test('exit all says when something has to wait', () => {
  expect(exitAllText({ inDoubt: 0, isWaiting: false })).toMatch(/on its way/)
  expect(exitAllText({ inDoubt: 0, isWaiting: true })).toMatch(/Not everything can be exited yet/)
})
