import { createContext, useContext } from 'react'
import { ApiFailure } from './client.ts'

export const LOGGED_OUT = 401
export const NOT_FOUND = 404

/** Told of every failure, so that the page can show the login once the session is over. */
export const FailureContext = createContext<(failure: ApiFailure) => void>(() => undefined)
export const useFailures = () => useContext(FailureContext)

export const asFailure = (error: unknown): ApiFailure =>
  error instanceof ApiFailure
    ? error
    : new ApiFailure(0, { reason: 'badAnswer', text: 'TradinX gave an answer that this page cannot read.' })
