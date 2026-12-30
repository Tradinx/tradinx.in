import { createContext, useContext } from 'react'
import type { Shared } from '../shared.ts'
import { ApiFailure } from './client.ts'
import type { TurnedOff } from './types.ts'

export const LOGGED_OUT = 401
export const NOT_FOUND = 404

/** Told of every failure, so that the page can show the login once the session is over. */
export const FailureContext = createContext<(failure: ApiFailure) => void>(() => undefined)
export const useFailures = () => useContext(FailureContext)

/** What the user must still read after the login is gone. `shared` has the names of the accounts. */
export type Disconnected = { result: TurnedOff; shared: Shared }
export const DisconnectedContext = createContext<(end: Disconnected) => void>(() => undefined)
export const useDisconnected = () => useContext(DisconnectedContext)

export const asFailure = (error: unknown): ApiFailure =>
  error instanceof ApiFailure
    ? error
    : new ApiFailure(0, { reason: 'badAnswer', text: 'TradinX gave an answer that this page cannot read.' })
