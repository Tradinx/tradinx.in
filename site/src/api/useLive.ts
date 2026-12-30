import { useCallback, useEffect, useRef, useState } from 'react'
import type { ApiFailure } from './client.ts'
import { ALWAYS_MS } from '../pace.ts'
import { asFailure, useFailures } from './session.ts'

export type Live<T> = {
  /** The last one that came, also when TradinX does not answer now. Null when none ever came. */
  value: T | null
  /** When it was asked for. */
  at: number | null
  /** Of the last try. */
  failure: ApiFailure | null
  /** Asks now. What was asked before counts no more. */
  refresh: () => void
}
type Known<T> = Omit<Live<T>, 'refresh'> & { key: string }

const nothing = <T>(key: string): Known<T> => ({ key, value: null, at: null, failure: null })

/** How long to wait before it asks again. It may depend on the last answer. After a failure it is never long. */
export type Pace<T> = number | ((last: T | null) => number)

/** Asks again and again while the page can be seen, one request at a time. */
export function useLive<T>(key: string, ask: (signal: AbortSignal) => Promise<T>, pace: Pace<T>): Live<T> {
  const [known, setKnown] = useState<Known<T>>(() => nothing(key))
  const onFailure = useFailures()
  const latest = useRef({ ask, pace, onFailure })
  const run = useRef<() => void>(() => undefined)

  useEffect(() => {
    latest.current = { ask, pace, onFailure }
  })

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined
    let request = new AbortController()
    let last: T | null = null
    const start = async () => {
      clearTimeout(timer)
      request.abort()
      if (document.hidden) return
      const own = new AbortController()
      request = own
      const at = Date.now()
      let longest = Infinity
      try {
        const value = await latest.current.ask(own.signal)
        if (own.signal.aborted) return
        last = value
        setKnown({ key, value, at, failure: null })
      } catch (error) {
        if (own.signal.aborted) return
        const failure = asFailure(error)
        longest = ALWAYS_MS
        setKnown((old) => ({ ...(old.key === key ? old : nothing<T>(key)), failure }))
        latest.current.onFailure(failure)
      }
      const { pace } = latest.current
      timer = setTimeout(start, Math.min(longest, typeof pace === 'number' ? pace : pace(last)))
    }
    const onVisibility = () => {
      clearTimeout(timer)
      if (!document.hidden) void start()
    }
    run.current = () => void start()
    document.addEventListener('visibilitychange', onVisibility)
    void start()
    return () => {
      document.removeEventListener('visibilitychange', onVisibility)
      clearTimeout(timer)
      request.abort()
    }
  }, [key])

  const refresh = useCallback(() => run.current(), [])
  const { value, at, failure } = known.key === key ? known : nothing<T>(key)
  return { value, at, failure, refresh }
}
