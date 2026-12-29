import type { ReactNode } from 'react'
import { loginAddress } from './api/client.ts'
import { usePlace } from './route.tsx'

/** The page of Cirrus where users add their broker accounts and log in to them. Empty: nobody has set it. */
const BROKERS = import.meta.env.VITE_BROKERS_URL ?? ''

/** Opens beside this page, so that nothing typed here is lost. */
export function BrokersLink({ className, children }: { className: string; children: ReactNode }) {
  if (!BROKERS) return <span>{children} in Cirrus, then come back here.</span>
  return <a className={className} href={BROKERS} target="_blank" rel="noreferrer">{children}<span className="sr"> (opens Cirrus)</span></a>
}

/** Comes back to the page that is open now. */
export function LoginLink({ className, next }: { className: string; next?: string }) {
  const { path, query } = usePlace()
  const here = query.size > 0 ? `${path}?${query}` : path
  return <a className={className} href={loginAddress(next ?? here)}>Login with Cirrus</a>
}
