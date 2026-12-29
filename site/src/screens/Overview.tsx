import { useState } from 'react'
import type { Setup } from '../api/types.ts'
import { useLive } from '../api/useLive.ts'
import { askDay, countCopies, type Day } from '../day.ts'
import { listText, openText, seconds } from '../format.ts'
import { BrokersLink } from '../links.tsx'
import { ALWAYS_MS } from '../pace.ts'
import { Alerts } from '../parts/Alerts.tsx'
import { Blank, Pnl, PricesAt, Stat, Tag } from '../parts/basics.tsx'
import { CopyTable } from '../parts/CopyTable.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { useSetupControls } from '../parts/setupControls.tsx'
import { openIn } from '../parts/units.tsx'
import { Link, PATHS } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { setupTag } from '../words.ts'

const LATEST = 4

export function Overview() {
  const day = useLive('day', askDay, ALWAYS_MS)
  const { accounts, alerts } = useShared()
  return (
    <Page title="Overview">
      <Loaded live={day} also={[accounts, alerts]}>
        {(value) => (
          <>
            <h1>Overview</h1>
            <OldValues lives={[day, alerts]} />
            <Alerts onChanged={day.refresh} />
            {value.setups.length === 0 && value.copies.rows.length === 0 ? <FirstUse /> : <Today day={value} refresh={day.refresh} />}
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

function Today({ day: { setups, pnl, copies }, refresh }: { day: Day; refresh: () => void }) {
  const [notKept, setNotKept] = useState<string[]>([])
  const { accounts } = useShared()
  const names = listText(notKept.map((id) => fullName(accounts.value, id)))
  return (
    <>
      <h2>Today</h2>
      <DayStats pnl={pnl} copies={copies} setups={setups} />
      <h2>Your setups</h2>
      {notKept.length > 0 && (
        <div className="notice" role="status">
          <div>What {names} has lost today does not count for its daily loss stop any more, because a price is missing.</div>
          <button type="button" className="btn" onClick={() => setNotKept([])}>Close</button>
        </div>
      )}
      {setups.length > 0
        ? <div className="setups">{setups.map((row) => <SetupCard key={row.id} setup={row} refresh={refresh} onDeleted={setNotKept} />)}</div>
        : <p className="empty">You have no setup.</p>}
      <h2>Latest copies</h2>
      {copies.rows.length > 0
        ? <CopyTable name="Latest copies" copies={copies.rows.slice(0, LATEST)} />
        : <p className="empty">Nothing was copied today yet.</p>}
      <p><Link to={PATHS.history}>See all history</Link></p>
    </>
  )
}

function DayStats({ pnl, copies, setups }: { pnl: Day['pnl']; copies: Day['copies']; setups: Setup[] }) {
  const { accounts } = useShared()
  const counts = countCopies(copies.rows)
  const more = copies.next === null ? '' : '+'
  const isPaper = (id: string) => accounts.value?.find((row) => row.id === id)?.isPaper === true
  const paper = setups.flatMap((row) => row.followers).filter((row) => isPaper(row.account)).length
  const paperNote = paper > 0 ? `Includes ${paper === 1 ? 'the paper account' : 'paper accounts'}` : undefined
  return (
    <>
      <dl className="stats">
        <Stat label="Net P&L, followers" note={pnl.notKnownIn > 0 ? `Not known in ${pnl.notKnownIn} of your accounts` : paperNote}><Pnl amount={pnl.total} /></Stat>
        <Stat label="Orders copied">{counts.copied}{more}</Stat>
        <Stat label="Not copied" note={counts.notKnown > 0 ? `And ${counts.notKnown} not known` : undefined}>{counts.missed}{more}</Stat>
        <Stat label="Slowest copy" note={more && 'Of the newest 100 orders'}>{counts.slowestMs === null ? 'None yet' : seconds(counts.slowestMs)}</Stat>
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
      </div>
      <Tag {...setupTag(setup.state, setup.start)} />
      <div className="row">{controls.next()}{controls.remove}<Link className="btn solid" to={page} aria-label={`Open ${setup.name}`}>Open</Link></div>
      {controls.notes}
    </article>
  )
}
