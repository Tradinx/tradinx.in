import type { ReactNode } from 'react'
import { Link, match, PATHS } from '../route.tsx'
import { Privacy } from '../screens/Privacy.tsx'
import { Terms } from '../screens/Terms.tsx'

export const LegalLinks = () => __LEGAL__ && (
  <nav className="legal-links" aria-label="Legal"><Link to={PATHS.terms}>Terms</Link><Link to={PATHS.privacy}>Privacy</Link></nav>
)

/** Null when this address is neither page, or when this site has none. */
export function legalPage(path: string): { title: string; page: ReactNode } | null {
  if (!__LEGAL__) return null
  if (match(PATHS.terms, path)) return { title: 'Terms of use', page: <Terms legal={__LEGAL__} /> }
  if (match(PATHS.privacy, path)) return { title: 'Privacy', page: <Privacy legal={__LEGAL__} /> }
  return null
}
