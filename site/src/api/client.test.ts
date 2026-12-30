import { afterEach, expect, test, vi } from 'vitest'
import { ApiFailure, get, loginAddress, send } from './client.ts'

const answerWith = (status: number, body: string | null, headers: Record<string, string> = {}) => {
  const fetch = vi.fn(async (_address: string, _init: RequestInit) => new Response(body, { status, headers }))
  vi.stubGlobal('fetch', fetch)
  return fetch
}
const failureOf = async (work: Promise<unknown>): Promise<ApiFailure> => {
  const failure = await work.then(() => null, (error: unknown) => error)
  if (!(failure instanceof ApiFailure)) throw new Error('It did not fail as expected')
  return failure
}

afterEach(() => vi.useRealTimers())

test('it sends the session and a JSON body', async () => {
  const fetch = answerWith(200, '{}')
  await send('POST', '/setups/a/off', { leaveOpen: true })
  const [address, init] = fetch.mock.calls[0] ?? []
  expect(address).toBe('/v1/setups/a/off')
  expect(init).toMatchObject({ method: 'POST', credentials: 'include', body: '{"leaveOpen":true}' })
  expect(new Headers(init?.headers).get('content-type')).toBe('application/json')
})

test('a refusal keeps the reason, the text and the units', async () => {
  const units = [{ account: 'a', instrument: 'x', name: 'X', units: 1, lots: null, isSold: false }]
  answerWith(409, JSON.stringify({ error: { reason: 'holdsCopied', text: 'Still open.', units } }))
  const failure = await failureOf(send('POST', '/x', {}))
  expect(failure).toMatchObject({ status: 409, isAnswered: true, error: { reason: 'holdsCopied', text: 'Still open.', units } })
})

test('after a change without an answer nobody says that it was not done', async () => {
  vi.stubGlobal('fetch', async () => { throw new TypeError('Failed to fetch') })
  const failure = await failureOf(send('POST', '/x', {}))
  expect(failure).toMatchObject({ status: 0, isAnswered: false })
  expect(failure.error.text).toContain('It may have been done')
})

test('a broken gateway in between is no answer either', async () => {
  answerWith(502, '<html>Bad gateway</html>')
  expect((await failureOf(send('POST', '/x', {}))).isAnswered).toBe(false)
  answerWith(200, '<html>Hello</html>')
  expect((await failureOf(get('/setups'))).isAnswered).toBe(false)
})

test('too many changes say how long to wait', async () => {
  answerWith(429, JSON.stringify({ error: { reason: 'tooMany', text: 'Too many changes.' } }), { 'retry-after': '12' })
  expect((await failureOf(send('POST', '/x', {}))).error.text).toBe('Too many changes. Try again in 12 seconds.')
})

test('it stops waiting for an answer', async () => {
  vi.useFakeTimers()
  vi.stubGlobal('fetch', (_: string, { signal }: RequestInit) => new Promise((_done, fail) => {
    signal?.addEventListener('abort', () => fail(signal.reason))
  }))
  const failed = failureOf(get('/setups'))
  await vi.advanceTimersByTimeAsync(10_000)
  expect((await failed).isAnswered).toBe(false)
})

test('the login leads back to the page', () => {
  expect(loginAddress('/setups/a?x=1')).toBe('/auth/start?next=%2Fsetups%2Fa%3Fx%3D1')
})

test('a change that has begun may answer without a body, but nothing else may', async () => {
  answerWith(202, '')
  expect(await send('POST', '/alerts/a/exit', {})).toBeNull()
  answerWith(202, '{}')
  expect(await send('POST', '/alerts/a/exit', {})).toEqual({})
  answerWith(200, '')
  expect((await failureOf(send('POST', '/setups/a/off', {}))).isAnswered).toBe(false)
})
