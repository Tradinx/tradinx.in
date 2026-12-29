import { useCallback, useEffect, useRef, useState } from 'react'
import type { ApiFailure } from './client.ts'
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

/** Asks again and again while the page can be seen, one request at a time. */
export function useLive<T>(key: string, ask: (signal: AbortSignal) => Promise<T>, everyMs: number): Live<T> {
  const [known, setKnown] = useState<Known<T>>(() => nothing(key))
  const onFailure = useFailures()
  const latest = useRef({ ask, everyMs, onFailure })
  const run = useRef<() => void>(() => undefined)

  useEffect(() => {
    latest.current = { ask, everyMs, onFailure }
  })

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined
    let request = new AbortController()
    const start = async () => {
      clearTimeout(timer)
      request.abort()
      if (document.hidden) return
      const own = new AbortController()
      request = own
      const at = Date.now()
      try {
        const value = await latest.current.ask(own.signal)
        if (own.signal.aborted) return
        setKnown({ key, value, at, failure: null })
      } catch (error) {
        if (own.signal.aborted) return
        const failure = asFailure(error)
        setKnown((old) => ({ ...(old.key === key ? old : nothing<T>(key)), failure }))
        latest.current.onFailure(failure)
      }
      timer = setTimeout(start, latest.current.everyMs)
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
