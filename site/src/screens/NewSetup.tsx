import { useState } from 'react'
import { get, send } from '../api/client.ts'
import type { Account, Setup } from '../api/types.ts'
import { asFailure } from '../api/session.ts'
import { useAction } from '../api/useAction.ts'
import { useLive } from '../api/useLive.ts'
import { type Draft, toInput, withoutGone } from '../draft.ts'
import { BrokersLink } from '../links.tsx'
import { ALWAYS_MS } from '../pace.ts'
import { Blank } from '../parts/basics.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { Problem } from '../parts/questions.tsx'
import { Wizard } from '../parts/Wizard.tsx'
import { go, isAt, PATHS } from '../route.tsx'
import { useShared } from '../shared.ts'
import { dropDraft, readDraft, writeDraft } from '../stored.ts'

/** The answer can be lost after the setup was saved. An account is in one setup only, so a new one with this lead is ours. */
async function foundAgain(error: unknown, lead: string, known: Setup[]): Promise<Setup> {
  if (asFailure(error).isAnswered) throw error
  const before = new Set(known.map((row) => row.id))
  const now = await get<Setup[]>('/setups').catch(() => [])
  const own = now.find((row) => row.lead === lead && !before.has(row.id))
  if (!own) throw error
  return own
}

/** Added to the address of a setup that was saved but not turned on. */
export const NOT_STARTED = '?start=failed'

export function NewSetup() {
  const { accounts } = useShared()
  const setups = useLive('setups', (signal) => get<Setup[]>('/setups', signal), ALWAYS_MS)
  return (
    <Page title="New setup">
      <Loaded live={accounts}>
        {(all) => (
          <Loaded live={setups}>
            {(known) => (all.length < 2 ? <NeedsAccounts /> : (
              <>
                <OldValues lives={[accounts, setups]} />
                <NewWizard accounts={all} setups={known} refresh={setups.refresh} />
              </>
            ))}
          </Loaded>
        )}
      </Loaded>
    </Page>
  )
}

const NeedsAccounts = () => (
  <>
    <h1>New setup</h1>
    <Blank title="You need two accounts" button={<BrokersLink className="btn solid">Add a broker account</BrokersLink>}>
      One you trade in and one that copies it. Add them in Cirrus, then come back here.
    </Blank>
  </>
)

function NewWizard({ accounts, setups, refresh }: { accounts: Account[]; setups: Setup[]; refresh: () => void }) {
  const { say } = useShared()
  const action = useAction()
  const [draft, setDraft] = useState<Draft>(() => withoutGone(readDraft(), accounts))
  const change = (next: Draft) => {
    setDraft(next)
    writeDraft(next)
  }
  const suggestedName = setups.length === 0 ? 'My setup' : `Setup ${setups.length + 1}`

  /** Two requests, because a setup is made off. When only the second fails, the setup is there all the same. */
  const turnOn = async () => {
    const outcome = await action.run(async () => {
      const input = toInput(draft, suggestedName)
      const made = await send<Setup>('POST', '/setups', input).then(
        (setup) => ({ setup, isSure: true }),
        async (error: unknown) => ({ setup: await foundAgain(error, input.lead, setups), isSure: false }),
      )
      dropDraft()
      const { setup } = made
      // It could be from another tab, so the user looks at it before it is turned on.
      if (!made.isSure) return { setup, isStarted: false }
      const isStarted = await send('POST', `/setups/${encodeURIComponent(setup.id)}/on`, { leaveOpen: false }).then(
        () => true,
        (error: unknown) => {
          say(error instanceof Error ? error.message : 'It was not turned on.')
          return false
        },
      )
      return { setup, isStarted }
    })
    if (!outcome) return
    if (outcome.failure) {
      refresh()
      return
    }
    const { setup, isStarted } = outcome.value
    if (isAt(PATHS.newSetup)) go(`${PATHS.setup(setup.id)}${isStarted ? '' : NOT_STARTED}`, 'replace')
  }

  return (
    <Wizard title="New setup" first={0} own={null} draft={draft} setDraft={change} accounts={accounts} setups={setups} suggestedName={suggestedName}
      finish={{ text: 'Turn on copying', tone: 'accent', isDisabled: action.isBusy, onClick: turnOn }}
      notes={<Problem failure={action.failure} />} />
  )
}
