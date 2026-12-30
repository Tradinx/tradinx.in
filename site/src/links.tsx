import type { ReactNode } from 'react'
import { loginAddress } from './api/client.ts'
import { REPO_URL } from './about.ts'
import { usePlace } from './route.tsx'
import { useShared } from './shared.ts'

/** The page of Cirrus for broker accounts. It opens beside this page, so that nothing typed here is lost. */
export function BrokersLink({ className, children }: { className: string; children: ReactNode }) {
  const address = useShared().me.value?.brokersUrl ?? ''
  if (!/^https?:\/\//.test(address)) return <span>{children} in Cirrus, then come back here.</span>
  return <a className={className} href={address} target="_blank" rel="noreferrer">{children}<span className="sr"> (opens Cirrus)</span></a>
}

export const RepoLink = ({ className, children }: { className?: string; children: ReactNode }) => (
  <a className={className} href={REPO_URL} target="_blank" rel="noopener">{children}</a>
)

/** Comes back to the page that is open now. */
export function LoginLink({ className, next }: { className: string; next?: string }) {
  const { path, query } = usePlace()
  const here = query.size > 0 ? `${path}?${query}` : path
  return <a className={className} href={loginAddress(next ?? here)}>Login with Cirrus</a>
}
