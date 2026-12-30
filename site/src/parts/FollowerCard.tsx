import { type ReactNode, useState } from 'react'
import { send } from '../api/client.ts'
import type { ExitAllDone, Follower, Setup } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { wholeRupees } from '../format.ts'
import { Link, PATHS } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { exitAllText, followerTag, sizeText } from '../words.ts'
import { AccountLabel, Pnl, Stat, Tag } from './basics.tsx'
import { Dialog } from './Dialog.tsx'
import { type Misfit, misfitOf, MisfitNote } from './misfit.tsx'
import { once } from './once.ts'
import { Buttons, heldBack, OpenQuestion, Problem } from './questions.tsx'
import { type Open, openIn, OpenList, openSum } from './units.tsx'

type CardProps = { setup: Setup; follower: Follower; onChanged: () => void }

export function FollowerCard({ setup, follower, onChanged }: CardProps) {
  const needsLogin = setup.notLoggedIn.includes(follower.account)
  return (
    <article className={`follower ${follower.state}`}>
      <header>
        <div><h3><AccountLabel id={follower.account} /></h3><p>{sizeText(follower.size)}</p></div>
        <Tag {...followerTag(follower, setup, needsLogin)} />
      </header>
      <dl>
        <Stat label="Net P&L"><Pnl amount={follower.pnlToday} /></Stat>
        <Stat label="Open">{openSum(follower.open)}</Stat>
      </dl>
      {follower.state === 'lossStop' && <p>The {follower.dailyLoss !== null && `${wholeRupees(follower.dailyLoss)} `}daily loss stop was hit. Exits are still copied.</p>}
      {needsLogin && <p><b>Broker login needed.</b> Until then nothing is copied here, exits included.</p>}
      {follower.leftOut !== null && <p>{follower.leftOut}</p>}
      {(setup.state === 'on' || setup.state === 'paused') && <FollowerButtons setup={setup} follower={follower} onChanged={onChanged} />}
    </article>
  )
}

function FollowerButtons({ setup, follower, onChanged }: CardProps): ReactNode {
  const { accounts, say } = useShared()
  const action = useAction()
  const [asking, setAsking] = useState<'stop' | 'exit' | 'resume' | null>(null)
  const name = fullName(accounts.value, follower.account)
  const path = `/setups/${encodeURIComponent(setup.id)}/followers/${encodeURIComponent(follower.account)}`
  // Without its name nobody can say whether it is the right one.
  const isNamed = accounts.value !== null
  const { state } = follower
  const canResume = state === 'paused' || state === 'stopped'

  const resume = (leaveOpen: boolean) => send<Setup>('POST', `${path}/resume`, { leaveOpen })
  const sayResumed = (now: Setup) => {
    const isOn = now.followers.find((row) => row.account === follower.account)?.state === 'on'
    say(isOn ? `Copying to ${name} is on for new orders` : `${name} still waits until tomorrow, because of its daily loss`)
  }
  const toggle = async () => {
    const outcome = await action.run(() => (canResume ? resume(false) : send<Setup>('POST', `${path}/pause`)))
    if (!outcome) return
    if (!outcome.failure && canResume) sayResumed(outcome.value)
    if (!outcome.failure && !canResume) say(`${name} is paused. Exits are still copied.`)
    if (heldBack(outcome.failure ?? undefined)) {
      action.forget()
      setAsking('resume')
    }
    onChanged()
  }
  const close = () => setAsking(null)
  const finish = (after: () => void) => {
    close()
    after()
    onChanged()
  }
  const open = openIn([follower])
  return (
    <>
      <div className="row">
        {setup.state === 'on' && (state === 'on' || canResume) && (
          <button type="button" className="btn" disabled={action.isBusy} onClick={once(toggle)} aria-label={`${canResume ? 'Resume' : 'Pause'} ${name}`}>{canResume ? 'Resume' : 'Pause'}</button>
        )}
        {state !== 'stopped' && <button type="button" className="btn" disabled={!isNamed} onClick={() => setAsking('stop')} aria-label={`Stop ${name}`}>Stop</button>}
        <button type="button" className="btn danger" disabled={!isNamed || state === 'leaving' || follower.open?.length === 0} onClick={() => setAsking('exit')} aria-label={`Exit all in ${name}`}>Exit all</button>
        <Link className="btn" to={PATHS.follower(setup.id, follower.account)} aria-label={`Edit size and limits of ${name}`}>Edit</Link>
      </div>
      <Problem failure={action.failure} />
      {asking === 'stop' && (
        <OpenQuestion title={`Stop copying to ${name}?`} yes="Stop copying" open={open} about="Open now, and nothing closes them by itself then:"
          send={(leaveOpen) => send<Setup>('POST', `${path}/stop`, { leaveOpen })}
          onDone={() => finish(() => say(`Copying to ${name} is stopped`))} onClose={close}>
          <p>New trades will not be copied. Its open positions stay open and you manage them yourself.</p>
        </OpenQuestion>
      )}
      {asking === 'resume' && (
        <OpenQuestion title={`Resume copying to ${name}?`} yes="Resume" open={open} about="Still open from before. They are not exited with the lead:"
          send={resume} onDone={(now) => finish(() => sayResumed(now))} onClose={close}>
          <p>New trades are copied again. You close what is open from before yourself.</p>
        </OpenQuestion>
      )}
      {asking === 'exit' && (
        <ExitAllQuestion name={name} path={path} open={open} onChanged={onChanged} onClose={close}
          onDone={(result) => finish(() => say(exitAllText(result)))} />
      )}
    </>
  )
}

type ExitAllProps = { name: string; path: string; open: Open; onDone: (result: ExitAllDone) => void; onChanged: () => void; onClose: () => void }

/** When the account does not hold what was copied, the user says yes to the numbers first. */
function ExitAllQuestion({ name, path, open, onDone, onChanged, onClose }: ExitAllProps) {
  const [misfit, setMisfit] = useState<Misfit | null>(null)
  const action = useAction()
  const onYes = async () => {
    const outcome = await action.run(() => send<ExitAllDone>('POST', `${path}/exit`, { numbersSeen: misfit?.numbers ?? null }))
    if (outcome === null) return
    if (!outcome.failure) {
      onDone(outcome.value)
      return
    }
    onChanged()
    const next = misfitOf(outcome.failure.error, misfit)
    if (next === null) return
    action.forget()
    setMisfit(next)
  }
  return (
    <Dialog title={`Exit all copied positions in ${name}?`} isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={misfit ? 'Exit anyway' : 'Exit all'} isDanger action={action} onYes={onYes} onClose={onClose} />}>
      <p>This closes everything TradinX copied into this account at market price, then stops copying to it.</p>
      {misfit ? <MisfitNote misfit={misfit} /> : <OpenList open={open} />}
      <Problem failure={action.failure} />
    </Dialog>
  )
}
