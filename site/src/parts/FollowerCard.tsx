import { type ReactNode, useState } from 'react'
import { send } from '../api/client.ts'
import type { Follower, Setup } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { wholeRupees } from '../format.ts'
import { Link, PATHS } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { followerTag, sizeText } from '../words.ts'
import { AccountLabel, Pnl, Stat, Tag } from './basics.tsx'
import { once } from './once.ts'
import { Confirm, Problem } from './questions.tsx'
import { openIn, OpenList, openSum } from './units.tsx'

type CardProps = { setup: Setup; follower: Follower; onChanged: () => void }

export function FollowerCard({ setup, follower, onChanged }: CardProps) {
  const needsLogin = setup.notLoggedIn.includes(follower.account)
  return (
    <article className={`follower ${follower.state}`}>
      <header>
        <div><h3><AccountLabel id={follower.account} /></h3><p>{sizeText(follower.size)}</p></div>
        <Tag {...followerTag(follower, setup.state, needsLogin)} />
      </header>
      <dl>
        <Stat label="Net P&L"><Pnl amount={follower.pnlToday} /></Stat>
        <Stat label="Open">{openSum(follower.open)}</Stat>
      </dl>
      {follower.state === 'lossStop' && <p>The {wholeRupees(follower.dailyLoss)} daily loss stop was hit. Exits are still copied.</p>}
      {needsLogin && <p><b>Broker login needed.</b> Until then nothing is copied here, exits included.</p>}
      {follower.leftOut !== null && <p>{follower.leftOut}</p>}
      {(setup.state === 'on' || setup.state === 'paused') && <FollowerButtons setup={setup} follower={follower} onChanged={onChanged} />}
    </article>
  )
}

function FollowerButtons({ setup, follower, onChanged }: CardProps): ReactNode {
  const { accounts, say } = useShared()
  const action = useAction()
  const [asking, setAsking] = useState<'stop' | 'exit' | null>(null)
  const name = fullName(accounts.value, follower.account)
  const path = `/setups/${encodeURIComponent(setup.id)}/followers/${encodeURIComponent(follower.account)}`
  const isPaused = follower.state === 'paused'

  const toggle = async () => {
    const outcome = await action.run(() => send('POST', `${path}/${isPaused ? 'resume' : 'pause'}`))
    if (outcome && !outcome.failure) say(isPaused ? `Copying to ${name} is on for new orders` : `${name} is paused. Exits are still copied.`)
    onChanged()
  }
  const close = () => setAsking(null)
  const finish = (text: string) => () => {
    close()
    say(text)
    onChanged()
  }
  return (
    <>
      <div className="row">
        {setup.state === 'on' && (follower.state === 'on' || isPaused) && (
          <button type="button" className="btn" disabled={action.isBusy} onClick={once(toggle)} aria-label={`${isPaused ? 'Resume' : 'Pause'} ${name}`}>{isPaused ? 'Resume' : 'Pause'}</button>
        )}
        {follower.state !== 'stopped' && <button type="button" className="btn" onClick={() => setAsking('stop')} aria-label={`Stop ${name}`}>Stop</button>}
        <button type="button" className="btn danger" disabled={follower.open?.length === 0} onClick={() => setAsking('exit')} aria-label={`Exit all in ${name}`}>Exit all</button>
        <Link className="btn" to={PATHS.follower(setup.id, follower.account)} aria-label={`Edit size and limits of ${name}`}>Edit</Link>
      </div>
      <Problem failure={action.failure} />
      {asking === 'stop' && (
        <Confirm title={`Stop copying to ${name}?`} yes="Stop copying" send={() => send('POST', `${path}/stop`)} onDone={finish(`Copying to ${name} is stopped`)} onClose={close}>
          <p>New trades will not be copied. Its open positions stay open and you manage them yourself.</p>
          <OpenList open={openIn([follower])} />
        </Confirm>
      )}
      {asking === 'exit' && (
        <Confirm title={`Exit all copied positions in ${name}?`} yes="Exit all" isDanger send={() => send('POST', `${path}/exit`)}
          onDone={finish('The exit is on its way. Copying to this account stops.')} onClose={close}>
          <p>This closes everything TradinX copied into this account at market price, then stops copying to it.</p>
          <OpenList open={openIn([follower])} />
        </Confirm>
      )}
    </>
  )
}
