import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react'
import type { ApiFailure } from './api/client.ts'
import { FailureContext, LOGGED_OUT } from './api/session.ts'
import { LoginLink } from './links.tsx'
import { Blank, Brand, NotThere } from './parts/basics.tsx'
import { Boundary } from './parts/Boundary.tsx'
import { Page } from './parts/Page.tsx'
import { Shell } from './parts/Shell.tsx'
import { match, PATHS, usePlace } from './route.tsx'
import { Detail } from './screens/Detail.tsx'
import { EditSetup } from './screens/EditSetup.tsx'
import { Follower } from './screens/Follower.tsx'
import { History } from './screens/History.tsx'
import { Home } from './screens/Home.tsx'
import { NewSetup } from './screens/NewSetup.tsx'
import { Overview } from './screens/Overview.tsx'
import { Settings } from './screens/Settings.tsx'

/** Each with the IDs from its address. */
const SCREENS: [shape: string, screen: (ids: string[]) => ReactNode][] = [
  [PATHS.overview, () => <Overview />],
  [PATHS.newSetup, () => <NewSetup />],
  ['/setups/*', ([id = '']) => <Detail id={id} />],
  ['/setups/*/edit', ([id = '']) => <EditSetup id={id} />],
  ['/setups/*/followers/*', ([id = '', account = '']) => <Follower id={id} account={account} />],
  [PATHS.history, () => <History />],
  [PATHS.settings, () => <Settings />],
]

function screenAt(path: string): ReactNode {
  for (const [shape, screen] of SCREENS) {
    const ids = match(shape, path)
    if (ids) return screen(ids)
  }
  return <Page title="Not there"><NotThere what="This page" /></Page>
}

const LoggedOut = () => (
  <div className="app-shell">
    <header className="top"><Brand to={PATHS.home} /></header>
    <main className="page" tabIndex={-1}>
      <Page title="Log in">
        <Blank isPage title="You are not logged in" button={<LoginLink className="btn solid" />}>
          Log in to see this page. Setups that are on do not need it to be open.
        </Blank>
      </Page>
    </main>
  </div>
)

/** A new page begins at its top, for the eyes and for the keyboard. */
function useStartOfPage(path: string): void {
  const before = useRef(path)
  useEffect(() => {
    if (before.current === path) return
    before.current = path
    window.scrollTo(0, 0)
    document.querySelector('main')?.focus({ preventScroll: true })
  }, [path])
}

export function App() {
  const { path } = usePlace()
  const [isLoggedOut, setIsLoggedOut] = useState(false)
  const onFailure = useCallback((failure: ApiFailure) => {
    if (failure.status === LOGGED_OUT) setIsLoggedOut(true)
  }, [])
  useStartOfPage(path)
  if (path === PATHS.home) return <Home />
  if (isLoggedOut) return <LoggedOut />
  return (
    <FailureContext value={onFailure}>
      <Boundary><Shell><Boundary key={path}>{screenAt(path)}</Boundary></Shell></Boundary>
    </FailureContext>
  )
}
