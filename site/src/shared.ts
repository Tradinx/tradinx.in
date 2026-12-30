import { createContext, useContext, useEffect, useState } from 'react'
import type { Account, Alert, Me } from './api/types.ts'
import type { Live } from './api/useLive.ts'

/** What every page of the app needs. */
export type Shared = {
  accounts: Live<Account[]>
  alerts: Live<Alert[]>
  me: Live<Me>
  /** Says in a line at the bottom that something was done. */
  say: (text: string) => void
}

export const SharedContext = createContext<Shared | null>(null)

export function useShared(): Shared {
  const shared = useContext(SharedContext)
  if (!shared) throw new Error('This belongs inside the app')
  return shared
}

export type AccountName = { name: string; tail: string }

/** Enough of a long ID to tell two accounts apart. */
const SHOWN_OF_ID = 6

/** An account that is not in the list still gets a name that tells it apart. */
export function nameOf(accounts: Account[] | null, id: string): AccountName {
  if (accounts === null) return { name: 'Account', tail: '(name not known now)' }
  const account = accounts.find((row) => row.id === id)
  return account ? { name: account.name, tail: account.tail } : { name: 'Account', tail: `not listed, ${id.slice(0, SHOWN_OF_ID)}` }
}

export const fullName = (accounts: Account[] | null, id: string): string => {
  const { name, tail } = nameOf(accounts, id)
  return `${name} ${tail}`
}

/** Goes on, so that an age on the page grows. */
export function useNow(everyMs: number): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), everyMs)
    return () => clearInterval(timer)
  }, [everyMs])
  return now
}
