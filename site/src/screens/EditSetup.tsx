import { useState } from 'react'
import { get, send } from '../api/client.ts'
import { NOT_FOUND } from '../api/session.ts'
import type { Account, Setup, SetupDetail } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { useLive } from '../api/useLive.ts'
import { type Draft, draftOf, startingRules, toInput } from '../draft.ts'
import { ALWAYS_MS } from '../pace.ts'
import { NotThere } from '../parts/basics.tsx'
import { ChangedElsewhere, isChangedElsewhere, useVersion } from '../parts/changed.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { heldBack, Problem } from '../parts/questions.tsx'
import { UnitList } from '../parts/units.tsx'
import { Wizard } from '../parts/Wizard.tsx'
import { go, isAt, Link, PATHS } from '../route.tsx'
import { useShared } from '../shared.ts'
import { readLimits } from '../stored.ts'

const FOLLOWERS_STEP = 1

export function EditSetup({ id }: { id: string }) {
  const { accounts } = useShared()
  const live = useLive(id, (signal) => get<SetupDetail>(`/setups/${encodeURIComponent(id)}`, signal), ALWAYS_MS)
  const setups = useLive('setups', (signal) => get<Setup[]>('/setups', signal), ALWAYS_MS)
  // Another number begins the form anew.
  const [round, setRound] = useState(0)
  if (live.failure?.status === NOT_FOUND || live.value?.state === 'unreadable') return <Page title="Not there"><NotThere what="This setup" /></Page>
  return (
    <Page title={`Edit ${live.value?.name ?? 'setup'}`}>
      <Loaded live={live}>
        {(setup) => (
          <Loaded live={accounts}>
            {(all) => (
              <Loaded live={setups}>
                {(known) => (
                  <>
                    <p className="crumb"><Link to={PATHS.overview}>Overview</Link> / <Link to={PATHS.setup(id)}>{setup.name}</Link> / Edit</p>
                    <OldValues lives={[live, accounts, setups]} />
                    <EditWizard key={round} setup={setup} accounts={all} setups={known} refresh={live.refresh} onReload={() => setRound(round + 1)} />
                  </>
                )}
              </Loaded>
            )}
          </Loaded>
        )}
      </Loaded>
    </Page>
  )
}

type EditProps = { setup: SetupDetail; accounts: Account[]; setups: Setup[]; refresh: () => void; onReload: () => void }

function EditWizard({ setup, accounts, setups, refresh, onReload }: EditProps) {
  const { say } = useShared()
  const action = useAction()
  const [saved] = useState<Draft>(() => draftOf(setup, startingRules(readLimits())))
  const [draft, setDraft] = useState(saved)
  const { version, isChanged, isHere } = useVersion(setup, action.failure)
  const held = heldBack(action.failure ?? undefined)

  const save = async () => {
    const outcome = await action.run(() => send('PUT', `/setups/${encodeURIComponent(setup.id)}`, { ...toInput(draft, setup.name), version }))
    if (!outcome) return
    if (outcome.failure) {
      refresh()
      return
    }
    say('Saved. Changes count from the next entry.')
    if (isAt(PATHS.editSetup(setup.id))) go(PATHS.setup(setup.id), 'replace')
  }

  return (
    <Wizard title={`Edit ${setup.name}`} first={FOLLOWERS_STEP} own={setup.id} saved={saved.followers} draft={draft} setDraft={setDraft} accounts={accounts} setups={setups} suggestedName={setup.name}
      finish={{ text: 'Save', tone: 'accent', isDisabled: action.isBusy || isChanged, onClick: save }}
      notes={(
        <>
          {isChanged && !action.isBusy && <ChangedElsewhere isHere={isHere} onReload={onReload} />}
          {!isChangedElsewhere(action.failure) && <Problem failure={action.failure} />}
          {held && <div className="notice bad"><div><p>These units are still open in accounts that you took out. Exit them first, or leave the accounts in.</p><UnitList units={held} /></div></div>}
        </>
      )} />
  )
}
