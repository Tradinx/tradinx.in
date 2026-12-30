import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react'
import type { ApiFailure } from './api/client.ts'
import { type Disconnected, DisconnectedContext, FailureContext, LOGGED_OUT } from './api/session.ts'
import { LoginLink } from './links.tsx'
import { Blank, Brand, NotThere } from './parts/basics.tsx'
import { Boundary } from './parts/Boundary.tsx'
import { LeftOpen } from './parts/LeftOpen.tsx'
import { LegalLinks, legalPage } from './parts/Legal.tsx'
import { Page } from './parts/Page.tsx'
import { Shell } from './parts/Shell.tsx'
import { go, match, PATHS, usePlace } from './route.tsx'
import { Detail } from './screens/Detail.tsx'
import { EditSetup } from './screens/EditSetup.tsx'
import { Follower } from './screens/Follower.tsx'
import { History } from './screens/History.tsx'
import { DISCONNECTED, Home } from './screens/Home.tsx'
import { NewSetup } from './screens/NewSetup.tsx'
import { Overview } from './screens/Overview.tsx'
import { Settings } from './screens/Settings.tsx'
import { SharedContext } from './shared.ts'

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

/** For what is shown without a login. It asks TradinX nothing. */
const Outside = ({ title, children }: { title: string; children: ReactNode }) => (
  <div className="app-shell">
    <header className="top"><Brand to={PATHS.home} /></header>
    <main className="page" tabIndex={-1}><Page title={title}>{children}</Page></main>
  </div>
)

const LoggedOut = () => (
  <Outside title="Log in">
    <Blank isPage title="You are not logged in" button={<LoginLink className="btn solid" />}>
      If you did not log out yourself, Cirrus may have ended the access. Then all setups are off, exits included. Log in now, or check your broker’s app.
    </Blank>
    <LegalLinks />
  </Outside>
)

/** Not on Home, because everybody can open that, and not in Settings, because that asks with a login that is gone. */
const AfterDisconnect = ({ end: { result, shared }, onRead }: { end: Disconnected; onRead: () => void }) => (
  <SharedContext value={shared}>
    <Outside title="Disconnected">
      <h1>TradinX is disconnected from Cirrus</h1>
      <div className="notice bad" role="alert"><div><b>Nothing is copied any more, exits included.</b><LeftOpen result={result} /></div></div>
      <button type="button" className="btn solid" onClick={onRead}>I have read this</button>
    </Outside>
  </SharedContext>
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
  const [end, setEnd] = useState<Disconnected | null>(null)
  const onFailure = useCallback((failure: ApiFailure) => {
    if (failure.status === LOGGED_OUT) setIsLoggedOut(true)
  }, [])
  useStartOfPage(path)
  if (end) return <AfterDisconnect end={end} onRead={() => { setEnd(null); go(PATHS.home + DISCONNECTED) }} />
  if (path === PATHS.home) return <Home />
  const legal = legalPage(path)
  if (legal) return <Outside title={legal.title}>{legal.page}<LegalLinks /></Outside>
  if (isLoggedOut) return <LoggedOut />
  return (
    <FailureContext value={onFailure}>
      <DisconnectedContext value={setEnd}>
        <Boundary><Shell><Boundary key={path}>{screenAt(path)}</Boundary></Shell></Boundary>
      </DisconnectedContext>
    </FailureContext>
  )
}
