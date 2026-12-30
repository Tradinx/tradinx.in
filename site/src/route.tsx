import { type AnchorHTMLAttributes, type MouseEvent, useMemo, useSyncExternalStore } from 'react'

const MOVED = 'tradinx:moved'

const subscribe = (onChange: () => void): (() => void) => {
  window.addEventListener('popstate', onChange)
  window.addEventListener(MOVED, onChange)
  return () => {
    window.removeEventListener('popstate', onChange)
    window.removeEventListener(MOVED, onChange)
  }
}
const address = (): string => window.location.pathname + window.location.search

export type Place = { path: string; query: URLSearchParams }

export function usePlace(): Place {
  const now = useSyncExternalStore(subscribe, address, () => PATHS.home)
  return useMemo(() => {
    const [path = '/', query = ''] = now.split('?')
    return { path, query: new URLSearchParams(query) }
  }, [now])
}

/** `replace` leaves no step for the back button. */
export function go(to: string, how: 'push' | 'replace' = 'push'): void {
  if (how === 'replace') window.history.replaceState(null, '', to)
  else window.history.pushState(null, '', to)
  window.dispatchEvent(new Event(MOVED))
}

/** False once the user has left the page while it was busy. */
export const isAt = (path: string): boolean => window.location.pathname === path

const isPlainClick = (event: MouseEvent): boolean =>
  event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey

type LinkProps = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> & { to: string }

/** A real link, so that it can be opened in another tab. */
export function Link({ to, ...rest }: LinkProps) {
  const onClick = (event: MouseEvent<HTMLAnchorElement>) => {
    if (!isPlainClick(event)) return
    event.preventDefault()
    go(to)
  }
  return <a {...rest} href={to} onClick={onClick} />
}

const part = encodeURIComponent
export const PATHS = {
  home: '/',
  overview: '/overview',
  history: '/history',
  settings: '/settings',
  newSetup: '/new-setup',
  terms: '/terms',
  privacy: '/privacy',
  setup: (id: string) => `/setups/${part(id)}`,
  editSetup: (id: string) => `/setups/${part(id)}/edit`,
  follower: (id: string, account: string) => `/setups/${part(id)}/followers/${part(account)}`,
}

/** The IDs in an address, or null when it is not of this shape. `*` stands for an ID. */
export function match(shape: string, path: string): string[] | null {
  const [wanted, given] = [shape.split('/'), path.replace(/\/$/, '').split('/')]
  if (wanted.length !== given.length || wanted.some((text, i) => text !== '*' && text !== given[i])) return null
  try {
    return given.filter((_, i) => wanted[i] === '*').map(decodeURIComponent)
  } catch {
    return null
  }
}
