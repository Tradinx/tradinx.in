import { useCallback, useRef, useState } from 'react'
import type { ApiFailure } from './client.ts'
import { asFailure, useFailures } from './session.ts'

export type Outcome<T> = { value: T; failure?: undefined } | { failure: ApiFailure }
export type Action = {
  isBusy: boolean
  /** Of the last try. */
  failure: ApiFailure | null
  /** Null when another one is still under way: then nothing is sent. */
  run: <T>(work: () => Promise<T>) => Promise<Outcome<T> | null>
  forget: () => void
}

/** One change at a time, so that two clicks send one request. */
export function useAction(): Action {
  // A ref, because the second click can come before the page is drawn again.
  const isRunning = useRef(false)
  const [isBusy, setIsBusy] = useState(false)
  const [failure, setFailure] = useState<ApiFailure | null>(null)
  const onFailure = useFailures()

  const run = useCallback(async <T>(work: () => Promise<T>): Promise<Outcome<T> | null> => {
    if (isRunning.current) return null
    isRunning.current = true
    setIsBusy(true)
    setFailure(null)
    try {
      return { value: await work() }
    } catch (error) {
      const failed = asFailure(error)
      setFailure(failed)
      onFailure(failed)
      return { failure: failed }
    } finally {
      isRunning.current = false
      setIsBusy(false)
    }
  }, [onFailure])

  const forget = useCallback(() => setFailure(null), [])
  return { isBusy, failure, run, forget }
}
