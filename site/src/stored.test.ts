import { expect, test, vi } from 'vitest'
import { emptyDraft, STARTING_LIMITS } from './draft.ts'
import { dropDraft, readDraft, readLimits, writeDraft, writeLimits } from './stored.ts'

test('what was kept is read again, until it is dropped', () => {
  const draft = { ...emptyDraft(STARTING_LIMITS), lead: 'zerodha', name: 'Mine' }
  writeDraft(draft)
  expect(readDraft()).toEqual(draft)
  dropDraft()
  expect(readDraft().lead).toBeNull()
})

test.each(['not json', '7', '{"name":1}', '{"name":null,"lead":null,"followers":[{}],"rules":{}}'])('what cannot be used counts as nothing: %s', (text) => {
  sessionStorage.setItem('tradinx.newSetup', text)
  localStorage.setItem('tradinx.startingLimits', text)
  expect(readDraft()).toEqual(emptyDraft(STARTING_LIMITS))
  expect(readLimits()).toEqual(STARTING_LIMITS)
})

test('a browser that keeps nothing breaks nothing', () => {
  vi.stubGlobal('localStorage', undefined)
  expect(writeLimits(STARTING_LIMITS)).toBe(false)
  expect(readLimits()).toEqual(STARTING_LIMITS)
})
