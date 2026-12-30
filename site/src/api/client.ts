import type { ApiError } from './types.ts'

/** Empty: the same origin. */
const API = (import.meta.env.VITE_API_URL ?? '').replace(/\/+$/, '')
const GET_WAIT_MS = 10_000
/** Longer, because a change goes on in the service, and its end is worth waiting for. */
const CHANGE_WAIT_MS = 60_000

const NO_ANSWER = 'TradinX did not answer.'
const NO_ANSWER_TO_CHANGE =
  'TradinX did not answer. It may have been done all the same. Look at what this page shows before you try again.'

type Method = 'GET' | 'POST' | 'PUT' | 'DELETE'

export class ApiFailure extends Error {
  /** 0 without an answer. */
  readonly status: number
  readonly error: ApiError

  constructor(status: number, error: ApiError) {
    super(error.text)
    this.status = status
    this.error = error
  }

  /** False when nobody knows what became of the request. */
  get isAnswered(): boolean {
    return this.status !== 0
  }
}

const noAnswer = (method: Method): ApiFailure =>
  new ApiFailure(0, { reason: 'noAnswer', text: method === 'GET' ? NO_ANSWER : NO_ANSWER_TO_CHANGE })

const isApiError = (error: unknown): error is ApiError =>
  typeof error === 'object' && error !== null && 'reason' in error && 'text' in error
  && typeof error.reason === 'string' && typeof error.text === 'string'

function refusal(method: Method, answer: Response, body: unknown): ApiFailure {
  const error = typeof body === 'object' && body !== null && 'error' in body ? body.error : null
  // Something in between answered, so nobody knows what the service did.
  if (!isApiError(error)) return noAnswer(method)
  const wait = Number(answer.headers.get('retry-after'))
  const text = answer.status === 429 && wait > 0 ? `${error.text} Try again in ${wait} seconds.` : error.text
  return new ApiFailure(answer.status, { ...error, text })
}

function parsed(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

async function request(method: Method, address: string, body: unknown, signal?: AbortSignal): Promise<unknown> {
  const stop = new AbortController()
  const timer = setTimeout(() => stop.abort(), method === 'GET' ? GET_WAIT_MS : CHANGE_WAIT_MS)
  const leave = () => stop.abort()
  signal?.addEventListener('abort', leave)
  try {
    const answer = await fetch(`${API}${address}`, {
      method,
      credentials: 'include',
      signal: stop.signal,
      ...(body === undefined ? {} : { body: JSON.stringify(body), headers: { 'content-type': 'application/json' } }),
    })
    if (answer.status === 204) return null
    const text = await answer.text()
    // It has begun, and there is nothing more to say.
    if (answer.status === 202 && text === '') return null
    const reply = parsed(text)
    if (!answer.ok) throw refusal(method, answer, reply)
    if (reply === undefined) throw noAnswer(method)
    return reply
  } catch (error) {
    throw error instanceof ApiFailure ? error : noAnswer(method)
  } finally {
    clearTimeout(timer)
    signal?.removeEventListener('abort', leave)
  }
}

export const get = <T>(path: string, signal?: AbortSignal): Promise<T> =>
  request('GET', `/v1${path}`, undefined, signal) as Promise<T>

/** Never sent again by itself. */
export const send = <T>(method: 'POST' | 'PUT' | 'DELETE', path: string, body?: unknown): Promise<T> =>
  request(method, `/v1${path}`, body) as Promise<T>

export async function logOut(): Promise<void> {
  await request('POST', '/auth/logout', undefined)
}

/** `next` is where the browser comes back to. */
export const loginAddress = (next: string): string => `${API}/auth/start?next=${encodeURIComponent(next)}`
