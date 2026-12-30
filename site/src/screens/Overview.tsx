import { useState } from 'react'
import { get } from '../api/client.ts'
import type { CopyPage, Setup } from '../api/types.ts'
import { useLive } from '../api/useLive.ts'
import { countCopies, type Counts, dayPnl } from '../day.ts'
import { indiaDay, listText, openText, seconds } from '../format.ts'
import { BrokersLink } from '../links.tsx'
import { ALWAYS_MS } from '../pace.ts'
import { Alerts } from '../parts/Alerts.tsx'
import { Blank, Pnl, PricesAt, Stat, Tag } from '../parts/basics.tsx'
import { CopyTable } from '../parts/CopyTable.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { LossNotKept } from '../parts/LossNotKept.tsx'
import { Page } from '../parts/Page.tsx'
import { useSetupControls } from '../parts/setupControls.tsx'
import { openIn } from '../parts/units.tsx'
import { Link, PATHS } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { isCutOff, NOT_KNOWN, setupTag } from '../words.ts'

const LATEST = 4

export function Overview() {
  const setups = useLive('setups', (signal) => get<Setup[]>('/setups', signal), ALWAYS_MS)
  const today = indiaDay(Date.now())
  // Apart, so that the setups and their buttons stay when only the copies do not come.
  const copies = useLive(today, (signal) => get<CopyPage>(`/copies?day=${today}`, signal), ALWAYS_MS)
  const { accounts, alerts, me } = useShared()
  const refresh = () => {
    setups.refresh()
    copies.refresh()
  }
  return (
    <Page title="Overview">
      <Loaded live={setups} also={[copies, accounts, alerts]}>
        {(value) => (
          <>
            <h1>Overview</h1>
            <OldValues lives={[setups, copies, alerts, me]} />
            <Alerts onChanged={refresh} />
            <Today setups={value} copies={copies.value} refresh={refresh} />
          </>
        )}
      </Loaded>
    </Page>
  )
}

const FirstUse = () => (
  <Blank title="Nothing is copied yet" button={
    <div className="row"><BrokersLink className="btn solid">Add a broker account</BrokersLink><Link className="btn" to={PATHS.newSetup}>Make a setup</Link></div>
  }>
    You need at least two accounts: one you trade in and one that copies it. A paper account works too.
  </Blank>
)

type TodayProps = {
  setups: Setup[]
  /** Null: they could not be loaded. */
  copies: CopyPage | null
  refresh: () => void
}

function Today({ setups, copies, refresh }: TodayProps) {
  const [notKept, setNotKept] = useState<string[]>([])
  if (setups.length === 0 && copies?.rows.length === 0 && notKept.length === 0) return <FirstUse />
  return (
    <>
      <h2>Today</h2>
      <DayStats copies={copies} setups={setups} />
      <h2>Your setups</h2>
      {notKept.length > 0 && (
        <div className="notice" role="status">
          <div><LossNotKept accounts={notKept} /></div>
          <button type="button" className="btn" onClick={() => setNotKept([])}>Close</button>
        </div>
      )}
      {setups.length > 0
        ? <div className="setups">{setups.map((row) => <SetupCard key={row.id} setup={row} refresh={refresh} onDeleted={setNotKept} />)}</div>
        : <p className="empty">You have no setup.</p>}
      <h2>Latest copies</h2>
      <Latest copies={copies} />
      <p><Link to={PATHS.history}>See all history</Link></p>
    </>
  )
}

function Latest({ copies }: { copies: CopyPage | null }) {
  if (copies === null) return <p className="notice bad"><b>The copies could not be loaded.</b></p>
  if (copies.rows.length === 0) return <p className="empty">Nothing was copied today yet.</p>
  return <CopyTable name="Latest copies" copies={copies.rows.slice(0, LATEST)} />
}

const slowest = ({ slowestMs }: Counts): string => (slowestMs === null ? 'None yet' : seconds(slowestMs))

function DayStats({ copies, setups }: { copies: CopyPage | null; setups: Setup[] }) {
  const { accounts } = useShared()
  const pnl = dayPnl(setups)
  const counts = copies && countCopies(copies.rows)
  const more = copies?.next ? '+' : ''
  const isPaper = (id: string) => accounts.value?.find((row) => row.id === id)?.isPaper === true
  const paper = setups.flatMap((row) => row.followers).filter((row) => isPaper(row.account)).length
  const paperNote = paper > 0 ? `Includes ${paper === 1 ? 'the paper account' : 'paper accounts'}` : undefined
  return (
    <>
      <dl className="stats">
        <Stat label="Net P&L, followers" note={pnl.notKnownIn > 0 ? `Not known in ${pnl.notKnownIn} of your accounts` : paperNote}><Pnl amount={pnl.total} /></Stat>
        <Stat label="Orders copied">{counts ? `${counts.copied}${more}` : NOT_KNOWN}</Stat>
        <Stat label="Not copied" note={counts && counts.notKnown > 0 ? `And ${counts.notKnown} not known` : undefined}>{counts ? `${counts.missed}${more}` : NOT_KNOWN}</Stat>
        <Stat label="Slowest copy" note={more && 'Of the newest 100 orders'}>{counts ? slowest(counts) : NOT_KNOWN}</Stat>
      </dl>
      <PricesAt at={pnl.pricesAt} />
    </>
  )
}

function SetupCard({ setup, refresh, onDeleted }: { setup: Setup; refresh: () => void; onDeleted: (lossNotKept: string[]) => void }) {
  const { accounts } = useShared()
  const controls = useSetupControls(setup, { onChanged: refresh, onDeleted: ({ lossNotKept }) => onDeleted(lossNotKept) })
  const nameOf = (id: string) => fullName(accounts.value, id)
  const { units, notKnownIn } = openIn(setup.followers)
  const page = PATHS.setup(setup.id)
  return (
    <article className="setup">
      <div className="setup-main">
        <h3><Link to={page}>{setup.name}</Link></h3>
        {setup.state === 'unreadable'
          ? <p>TradinX cannot read this setup. What is open in it is not known. Check your broker’s app.</p>
          : <p>{setup.lead === null ? 'Lead not known' : nameOf(setup.lead)} to {setup.followers.map((row) => nameOf(row.account)).join(', ')}.
            {setup.state === 'off' && units.length > 0 && ` Still open, and nothing closes it: ${openText(units)}.`}
            {setup.state === 'off' && notKnownIn.length > 0 && ` What is still open in ${listText(notKnownIn.map(nameOf))} is not known. Check your broker’s app.`}</p>}
        {isCutOff(setup) && <p><b>The orders of {setup.lead === null ? 'the lead' : nameOf(setup.lead)} do not reach TradinX now.</b> Until they do, nothing is copied, exits included. Check whether the account is logged in at its broker.</p>}
        {setup.notLoggedIn.length > 0 && <p><b>Broker login needed in {listText(setup.notLoggedIn.map(nameOf))}.</b> Until then nothing is copied there, exits included.</p>}
      </div>
      <Tag {...setupTag(setup)} />
      <div className="row">{controls.next()}{controls.remove}<Link className="btn solid" to={page} aria-label={`Open ${setup.name}`}>Open</Link></div>
      {controls.notes}
    </article>
  )
}
