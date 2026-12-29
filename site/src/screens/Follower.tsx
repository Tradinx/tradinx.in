import { useState } from 'react'
import { get, send } from '../api/client.ts'
import { NOT_FOUND } from '../api/session.ts'
import type { Follower as FollowerRow, SetupDetail } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { useLive } from '../api/useLive.ts'
import { areRulesOk, followerDraft, followerInput, inputOf, isSizeOk } from '../draft.ts'
import { ALWAYS_MS } from '../pace.ts'
import { NotThere } from '../parts/basics.tsx'
import { ChangedElsewhere, isChangedElsewhere, useVersion } from '../parts/changed.tsx'
import { RuleFields, SizeFields, SizePreview } from '../parts/fields.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { Problem } from '../parts/questions.tsx'
import { go, isAt, Link, PATHS } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'

/** Size and limits of one follower. */
export function Follower({ id, account }: { id: string; account: string }) {
  const { accounts } = useShared()
  const live = useLive(id, (signal) => get<SetupDetail>(`/setups/${encodeURIComponent(id)}`, signal), ALWAYS_MS)
  const [round, setRound] = useState(0)
  if (live.failure?.status === NOT_FOUND) return <Page title="Not there"><NotThere what="This setup" /></Page>
  const name = fullName(accounts.value, account)
  return (
    <Page title={name}>
      <Loaded live={live} also={[accounts]}>
        {(setup) => {
          const follower = setup.followers.find((row) => row.account === account)
          if (!follower) return <NotThere what="This account" />
          return (
            <>
              <p className="crumb"><Link to={PATHS.overview}>Overview</Link> / <Link to={PATHS.setup(id)}>{setup.name}</Link> / {name}</p>
              <div className="head"><h1>{name}</h1></div>
              <OldValues lives={[live]} />
              <FollowerForm key={round} setup={setup} follower={follower} name={name} refresh={live.refresh} onReload={() => setRound(round + 1)} />
            </>
          )
        }}
      </Loaded>
    </Page>
  )
}

type FormProps = { setup: SetupDetail; follower: FollowerRow; name: string; refresh: () => void; onReload: () => void }

function FollowerForm({ setup, follower, name, refresh, onReload }: FormProps) {
  const { say } = useShared()
  const action = useAction()
  const input = inputOf(setup)
  const [draft, setDraft] = useState(() => followerDraft(follower))
  const { version, isChanged, isHere } = useVersion(setup, action.failure)
  const isOk = isSizeOk(draft.size) && areRulesOk(draft.rules)

  /** The other followers go back as they are. With another version nothing is saved. */
  const save = async () => {
    const followers = input.followers.map((row) => (row.account === follower.account ? followerInput(draft) : row))
    const outcome = await action.run(() => send('PUT', `/setups/${encodeURIComponent(setup.id)}`, { ...input, followers, version }))
    if (!outcome) return
    if (outcome.failure) {
      refresh()
      return
    }
    say(`${name} saved`)
    if (isAt(PATHS.follower(setup.id, follower.account))) go(PATHS.setup(setup.id))
  }

  return (
    <>
      <section className="panel">
        <h2>Size</h2>
        <div className="limits"><SizeFields value={draft.size} onChange={(size) => setDraft({ ...draft, size })} /></div>
        <SizePreview size={draft.size} />
      </section>
      <section className="panel"><h2>Limits</h2><RuleFields value={draft.rules} onChange={(rules) => setDraft({ ...draft, rules })} /></section>
      <section className="panel">
        <p>Changes count from the next entry. What is already copied stays, and its exits are copied as before.</p>
        {isChanged && !action.isBusy && <ChangedElsewhere isHere={isHere} onReload={onReload} />}
        {!isChangedElsewhere(action.failure) && <Problem failure={action.failure} />}
        <div className="row end">
          <Link className="btn" to={PATHS.setup(setup.id)}>Cancel</Link>
          <button type="button" className="btn solid" disabled={!isOk || isChanged || action.isBusy} onClick={save}>Save</button>
        </div>
      </section>
    </>
  )
}
