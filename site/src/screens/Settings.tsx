import { useState } from 'react'
import { get, logOut, send } from '../api/client.ts'
import type { Account, Setup } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { useLive } from '../api/useLive.ts'
import { limitErrors, type Limits } from '../draft.ts'
import { BrokersLink } from '../links.tsx'
import { ALWAYS_MS } from '../pace.ts'
import { AccountLabel } from '../parts/basics.tsx'
import { LimitFields } from '../parts/fields.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { OpenQuestion, Problem } from '../parts/questions.tsx'
import { FeedTag } from '../parts/steps.tsx'
import { openIn } from '../parts/units.tsx'
import { go, PATHS } from '../route.tsx'
import { useShared } from '../shared.ts'
import { dropDraft, readLimits, writeLimits } from '../stored.ts'

export function Settings() {
  const { accounts } = useShared()
  return (
    <Page title="Settings">
      <Loaded live={accounts}>
        {(all) => (
          <>
            <h1>Settings</h1>
            <OldValues lives={[accounts]} />
            <Accounts accounts={all} />
            <StartingLimits />
          </>
        )}
      </Loaded>
      <Login />
    </Page>
  )
}

const Accounts = ({ accounts }: { accounts: Account[] }) => (
  <section className="panel">
    <h2>Accounts</h2>
    <p>These come from your Cirrus login.</p>
    <ul className="accounts">
      {accounts.length === 0 && <li>No broker accounts yet</li>}
      {accounts.map((row) => <li key={row.id}><span><AccountLabel id={row.id} /></span><FeedTag account={row} /></li>)}
    </ul>
    <p>Follower only means Cirrus sees fills in that account too late to copy them. It can still copy another account.</p>
    <BrokersLink className="btn">Add or log in to a broker account</BrokersLink>
  </section>
)

function StartingLimits() {
  const [limits, setLimits] = useState<Limits>(readLimits)
  const [isKept, setIsKept] = useState(true)
  const change = (next: Limits) => {
    setLimits(next)
    // Wrong ones are shown as such, and the last right ones stay.
    if (Object.keys(limitErrors(next)).length === 0) setIsKept(writeLimits(next))
  }
  return (
    <section className="panel">
      <h2>Starting limits for new followers</h2>
      <LimitFields value={limits} onChange={change} />
      <p role="status">{isKept ? 'Kept in this browser. Followers that you have already stay as they are.' : 'This browser does not keep them.'}</p>
    </section>
  )
}

function Login() {
  const action = useAction()
  const [isAsking, setIsAsking] = useState(false)
  const setups = useLive('setups', (signal) => get<Setup[]>('/setups', signal), ALWAYS_MS)
  const isAllKnown = setups.value !== null && setups.failure === null && setups.value.every((row) => row.state !== 'unreadable')
  const leave = (ending = '') => {
    dropDraft()
    go(PATHS.home + ending)
  }
  const onLogOut = async () => {
    const outcome = await action.run(logOut)
    if (outcome && !outcome.failure) leave()
  }
  return (
    <section className="panel">
      <h2>Login</h2>
      <p>Disconnecting stops all copying at once, exits included. Open positions stay open. Use Exit all first if you want them closed.</p>
      <div className="row">
        <button type="button" className="btn" disabled={action.isBusy} onClick={onLogOut}>Log out</button>
        <button type="button" className="btn danger" onClick={() => setIsAsking(true)}>Disconnect from Cirrus</button>
      </div>
      <Problem failure={action.failure} />
      {isAsking && (
        <OpenQuestion title="Disconnect from Cirrus?" yes="Disconnect" isDanger open={openIn((setups.value ?? []).flatMap((row) => row.followers))}
          about="Open now, and nothing closes them by itself then:"
          send={(leaveOpen) => send('POST', '/disconnect', { leaveOpen })}
          onDone={() => leave('?login=disconnected')} onClose={() => setIsAsking(false)}>
          <p>All copying stops at once, exits included. Open positions stay open. Use Exit all first if you want them closed.</p>
          {!isAllKnown && <p><b>What is open is not fully known here now.</b> Check your broker’s app first.</p>}
        </OpenQuestion>
      )}
    </section>
  )
}
