import { act, renderHook } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import { ApiFailure } from './client.ts'
import { useAction } from './useAction.ts'

test('a_button_sends_once', async () => {
  const dones: (() => void)[] = []
  const work = vi.fn(() => new Promise<void>((done) => { dones.push(done) }))
  const { result } = renderHook(() => useAction())
  act(() => {
    void result.current.run(work)
    void result.current.run(work)
  })
  expect(work).toHaveBeenCalledTimes(1)
  expect(result.current.isBusy).toBe(true)
  await act(async () => dones[0]?.())
  expect(result.current.isBusy).toBe(false)
})

test('a failure stays until the next try', async () => {
  const { result } = renderHook(() => useAction())
  const failure = new ApiFailure(503, { reason: 'notReady', text: 'Try again.' })
  let given: ApiFailure | undefined
  await act(async () => { given = (await result.current.run(async () => { throw failure }))?.failure })
  expect(given).toBe(failure)
  expect(result.current.failure).toBe(failure)
  await act(async () => { await result.current.run(async () => 1) })
  expect(result.current.failure).toBeNull()
})
