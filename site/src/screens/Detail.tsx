import { type ReactNode, useEffect, useState } from 'react'
import { get } from '../api/client.ts'
import { NOT_FOUND } from '../api/session.ts'
import type { Alert, SetupDetail, SetupState, TurnedOff } from '../api/types.ts'
import { useLive } from '../api/useLive.ts'
import { ALWAYS_MS, LIVE_MS } from '../pace.ts'
import { Alerts } from '../parts/Alerts.tsx'
import { Blank, NotThere, Pnl, PricesAt, Stat, Tag } from '../parts/basics.tsx'
import { Feed } from '../parts/Feed.tsx'
import { FollowerCard } from '../parts/FollowerCard.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { useSetupControls } from '../parts/setupControls.tsx'
import { openSum, UnitList } from '../parts/units.tsx'
import { Link, PATHS, usePlace } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { NOT_KNOWN, setupTag } from '../words.ts'

/** So many copies come with a setup. */
const MOST_COPIES = 50

const paceOf = (setup: SetupDetail | null): number => (setup?.state === 'on' ? LIVE_MS : ALWAYS_MS)

export function Detail({ id }: { id: string }) {
  const live = useLive(id, (signal) => get<SetupDetail>(`/setups/${encodeURIComponent(id)}`, signal), paceOf)
  const { accounts, alerts, me } = useShared()
  if (live.failure?.status === NOT_FOUND) return <Page title="Not there"><NotThere what="This setup" /></Page>
  return (
    <Page title={live.value?.name ?? 'Setup'}>
      <Loaded live={live} also={[accounts, alerts]}>
        {(setup) => (
          <>
            <p className="crumb"><Link to={PATHS.overview}>Overview</Link> / {setup.name}</p>
            <SetupPage setup={setup} refresh={live.refresh} old={<OldValues lives={[live, alerts, me]} />} />
          </>
        )}
      </Loaded>
    </Page>
  )
}

/** Those of the setup and of its accounts, and those about everything. */
const belongsTo = (setup: SetupDetail) => (alert: Alert): boolean => {
  if (alert.setup !== null) return alert.setup === setup.id
  return alert.account === null || alert.account === setup.lead || setup.followers.some((row) => row.account === alert.account)
}

function SetupPage({ setup, refresh, old }: { setup: SetupDetail; refresh: () => void; old: ReactNode }) {
  const [turnedOff, setTurnedOff] = useState<TurnedOff | null>(null)
  const controls = useSetupControls(setup, { onChanged: refresh, onTurnedOff: setTurnedOff })
  useEffect(() => {
    if (setup.state === 'on' || setup.state === 'paused') setTurnedOff(null)
  }, [setup.state])
  const { query } = usePlace()
  const isReadable = setup.state !== 'unreadable'
  // Its start was refused before it began, so the service keeps no reason.
  const isOnlySaved = query.get('start') === 'failed' && setup.state === 'off' && setup.start === null
  return (
    <>
      <div className="head">
        <h1>{setup.name}</h1><Tag {...setupTag(setup.state, setup.start)} />
        <div className="row push">
          {isReadable && <Link className="btn" to={PATHS.editSetup(setup.id)} aria-label={`Edit ${setup.name}`}>Edit</Link>}
          {controls.off}{controls.next('solid')}
        </div>
      </div>
      {old}
      {controls.notes}
      {isOnlySaved && <p className="notice bad" role="alert"><span><b>The setup is saved, but it is not turned on.</b> Nothing is copied. Turn it on here.</span></p>}
      {turnedOff && setup.state === 'off' && <OffNote result={turnedOff} onClose={() => setTurnedOff(null)} />}
      <Alerts isHere={belongsTo(setup)} onChanged={refresh} />
      {isReadable ? <Board setup={setup} refresh={refresh} /> : <Unreadable />}
      <h2>Live feed</h2>
      <FeedOrWait setup={setup} />
    </>
  )
}

const Unreadable = () => (
  <Blank title="This setup cannot be read">What is open in it is not known. Check your broker’s app.</Blank>
)

function OffNote({ result: { leftOpen, exitMayBeOut, entryMayFill }, onClose }: { result: TurnedOff; onClose: () => void }) {
  return (
    <div className="notice" role="status">
      <div>
        <b>This setup is off.</b>
        {leftOpen === null && <p>What is still open is not known. Nothing closes it by itself. Check your broker’s app.</p>}
        {leftOpen !== null && leftOpen.length > 0 && <><p>These units stay open, and nothing closes them by itself:</p><UnitList units={leftOpen} /></>}
        {entryMayFill && <p>An entry order has already left and can still fill. What it opens stays open, and nothing closes it by itself. Look in your broker’s app.</p>}
        {exitMayBeOut && <p>An exit has already left and can still fill. Look at the position in your broker’s app before you exit anything yourself.</p>}
      </div>
      <button type="button" className="btn" onClick={onClose}>Close</button>
    </div>
  )
}

function Board({ setup, refresh }: { setup: SetupDetail; refresh: () => void }) {
  return (
    <>
      <div className="board">
        <Lead setup={setup} />
        <div className="followers">
          {setup.followers.map((row) => <FollowerCard key={row.account} setup={setup} follower={row} onChanged={refresh} />)}
        </div>
      </div>
      <PricesAt at={setup.pricesAt} />
    </>
  )
}

function Lead({ setup }: { setup: SetupDetail }) {
  const { accounts } = useShared()
  const isConnected = setup.feed === 'connected'
  const isOff = setup.state === 'off' || setup.state === 'beingTurnedOff'
  return (
    <section className="lead" aria-label="Lead">
      <small>Lead</small>
      <h2>{setup.lead === null ? NOT_KNOWN : fullName(accounts.value, setup.lead)}</h2>
      <p>
        {isConnected && <><Tag tone="ok" text="Live" /> Order feed connected</>}
        {!isConnected && isOff && <><Tag tone="mute" text="Not live" /> Not connected</>}
        {!isConnected && !isOff && <><Tag tone="bad" text="Not live" /> <span>No connection. Nothing is copied until it is back.</span></>}
      </p>
      <dl>
        <Stat label="Net P&L"><Pnl amount={setup.leadPnl} /></Stat>
        <Stat label="Open">{openSum(setup.leadOpen)}</Stat>
      </dl>
    </section>
  )
}

const WAITING: Partial<Record<SetupState, string>> = {
  on: 'Trade in the lead as you always do. Its next fill shows here with every copy.',
  paused: 'New entries are not copied while the setup is paused. Exits are.',
}

function FeedOrWait({ setup }: { setup: SetupDetail }) {
  if (setup.copies.length === 0) {
    return (
      <Blank title="Waiting for the first fill">
        {WAITING[setup.state] ?? 'Turn the setup on first. Only new orders are copied.'}
      </Blank>
    )
  }
  return (
    <>
      <Feed copies={setup.copies} />
      {setup.copies.length >= MOST_COPIES && <p><Link to={PATHS.history}>See all history</Link></p>}
    </>
  )
}
