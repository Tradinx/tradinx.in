import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { get } from '../api/client.ts'
import type { Account, Alert, Me } from '../api/types.ts'
import { useLive } from '../api/useLive.ts'
import { ACCOUNTS_MS, ALWAYS_MS } from '../pace.ts'
import { Link, PATHS, usePlace } from '../route.tsx'
import { type Shared, SharedContext, useShared } from '../shared.ts'
import { Brand } from './basics.tsx'

const TOAST_MS = 5000
const LINKS: [string, string][] = [[PATHS.overview, 'Overview'], [PATHS.history, 'History'], [PATHS.settings, 'Settings']]

/** Without them no account has a name, so the first answer is asked for as often as anything else. */
const accountsPace = (last: Account[] | null): number => (last === null ? ALWAYS_MS : ACCOUNTS_MS)

/** The frame of every page after the login, and what all of them share. */
export function Shell({ children }: { children: ReactNode }) {
  const accounts = useLive('accounts', (signal) => get<Account[]>('/accounts', signal), accountsPace)
  const alerts = useLive('alerts', (signal) => get<Alert[]>('/alerts', signal), ALWAYS_MS)
  const me = useLive('me', (signal) => get<Me>('/me', signal), ALWAYS_MS)
  const [toast, say] = useToast()
  const shared = useMemo<Shared>(() => ({ accounts, alerts, me, say }), [accounts, alerts, me, say])
  return (
    <SharedContext value={shared}>
      <div className="app-shell">
        <Top />
        <main className="page" tabIndex={-1}>
          {me.value?.isCopying === false && <NotCopying />}
          {me.value === null && me.failure && <CopyingNotKnown />}
          {accounts.value === null && accounts.failure && me.value !== null && <NamesNotKnown />}
          {children}
        </main>
      </div>
      {createPortal(<div className={`toast ${toast.isShown ? 'show' : ''}`} role="status">{toast.text}</div>, document.body)}
    </SharedContext>
  )
}

const NotCopying = () => (
  <p className="notice bad" role="alert">
    <span><b>TradinX is not copying right now.</b> That includes exits. It goes on by itself once it works again. Check your positions in your broker’s app until then.</span>
  </p>
)

const CopyingNotKnown = () => (
  <p className="notice bad" role="alert">
    <span><b>Nobody knows whether TradinX is copying now.</b> That includes exits. Check your positions in your broker’s app until this goes away.</span>
  </p>
)

const NamesNotKnown = () => (
  <p className="notice bad" role="alert">
    <span><b>The names of your accounts are not known now.</b> Exit all and Stop wait until they are here again, so that you do not use them in the wrong account.</span>
  </p>
)

function Top() {
  const { path } = usePlace()
  const isHere = (to: string) => path === to || (to === PATHS.overview && path.startsWith('/setups/'))
  return (
    <header className="top">
      <Brand to={PATHS.overview} />
      <nav aria-label="TradinX">
        {LINKS.map(([to, text]) => (
          <Link key={to} to={to} aria-current={isHere(to) ? 'page' : undefined}>{text}{to === PATHS.overview && <AlertCount />}</Link>
        ))}
      </nav>
      <Link className="btn accent" to={PATHS.newSetup}>New setup</Link>
    </header>
  )
}

function AlertCount() {
  const { alerts } = useShared()
  if (alerts.value === null) return alerts.failure && <Count text="?" name="Alerts not known" />
  const { length } = alerts.value
  return length > 0 && <Count text={String(length)} name={`${length} open ${length === 1 ? 'alert' : 'alerts'}`} />
}
const Count = ({ text, name }: { text: string; name: string }) => (
  <> <span className="count" aria-hidden="true">{text}</span><span className="sr">{name}</span></>
)

function useToast(): [{ text: string; isShown: boolean }, (text: string) => void] {
  const [toast, setToast] = useState({ text: '', isShown: false })
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const say = useCallback((text: string) => {
    clearTimeout(timer.current)
    setToast({ text, isShown: true })
    timer.current = setTimeout(() => setToast({ text, isShown: false }), TOAST_MS)
  }, [])
  useEffect(() => () => clearTimeout(timer.current), [])
  return [toast, say]
}
