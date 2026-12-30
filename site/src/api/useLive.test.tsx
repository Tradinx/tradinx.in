import { act, renderHook } from '@testing-library/react'
import { beforeEach, expect, test, vi } from 'vitest'
import { hidePage } from '../testing/world.ts'
import { ApiFailure } from './client.ts'
import { useLive } from './useLive.ts'

const SECOND = 1000
const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const failure = () => new ApiFailure(0, { reason: 'noAnswer', text: 'TradinX did not answer.' })

beforeEach(() => {
  vi.useFakeTimers()
})

test('it asks again and again', async () => {
  const ask = vi.fn(async () => ask.mock.calls.length)
  const { result } = renderHook(() => useLive('a', ask, 5 * SECOND))
  expect(result.current).toMatchObject({ value: null, failure: null })
  await wait(0)
  expect(result.current.value).toBe(1)
  await wait(5 * SECOND)
  expect(result.current.value).toBe(2)
})

test('the_last_values_stay_with_their_age_when_the_api_is_away', async () => {
  const start = Date.now()
  const ask = vi.fn(async () => 'open')
  const { result } = renderHook(() => useLive('a', ask, 5 * SECOND))
  await wait(0)
  ask.mockImplementation(async () => { throw failure() })
  await wait(10 * SECOND)
  expect(result.current).toMatchObject({ value: 'open', at: start })
  expect(result.current.failure?.isAnswered).toBe(false)
  ask.mockImplementation(async () => 'closed')
  await wait(5 * SECOND)
  expect(result.current).toMatchObject({ value: 'closed', failure: null })
})

test('what is seldom asked for is asked again soon after a failure', async () => {
  const ask = vi.fn(async () => 'open')
  const { result } = renderHook(() => useLive('a', ask, 300 * SECOND))
  await wait(0)
  ask.mockImplementationOnce(async () => { throw failure() })
  await wait(300 * SECOND)
  expect(result.current.failure).not.toBeNull()
  await wait(5 * SECOND)
  expect(result.current).toMatchObject({ value: 'open', failure: null })
})

test('a_hidden_page_asks_nothing', async () => {
  const ask = vi.fn(async () => 1)
  renderHook(() => useLive('a', ask, 5 * SECOND))
  await wait(0)
  act(() => hidePage(true))
  await wait(60 * SECOND)
  expect(ask).toHaveBeenCalledTimes(1)
  act(() => hidePage(false))
  await wait(0)
  expect(ask).toHaveBeenCalledTimes(2)
  await wait(5 * SECOND)
  expect(ask).toHaveBeenCalledTimes(3)
})

test('an answer from before a change never hides what came after it', async () => {
  const answers: ((value: string) => void)[] = []
  const ask = vi.fn(() => new Promise<string>((done) => { answers.push(done) }))
  const { result } = renderHook(() => useLive('a', ask, 5 * SECOND))
  act(() => result.current.refresh())
  await act(async () => answers[1]?.('new'))
  await act(async () => answers[0]?.('old'))
  expect(result.current.value).toBe('new')
})

test('another thing starts with nothing, not with the values of the one before', async () => {
  const ask = vi.fn(async () => 'first')
  const { result, rerender } = renderHook(({ key }) => useLive(key, ask, 5 * SECOND), { initialProps: { key: 'a' } })
  await wait(0)
  ask.mockImplementation(() => new Promise(() => undefined))
  rerender({ key: 'b' })
  expect(result.current.value).toBeNull()
})

test('it asks one at a time, also when the answers are slow', async () => {
  const ask = vi.fn(() => new Promise<number>((done) => setTimeout(() => done(1), 8 * SECOND)))
  renderHook(() => useLive('a', ask, 2 * SECOND))
  await wait(9 * SECOND)
  expect(ask).toHaveBeenCalledTimes(1)
  await wait(1 * SECOND)
  expect(ask).toHaveBeenCalledTimes(2)
})
