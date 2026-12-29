import { type ReactNode, useEffect, useRef, useState } from 'react'
import { send } from '../api/client.ts'
import type { Deleted, OpenUnits, Setup, TurnedOff } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { useShared } from '../shared.ts'
import { heldBack, OpenQuestion, Problem } from './questions.tsx'
import { mayBeOpen, openIn, UnitList } from './units.tsx'

type Asking = { about: 'on' | 'off' | 'delete'; named: OpenUnits[] | null }

export type SetupControls = {
  /** Pause, resume or turn on, whatever comes next. */
  next: (tone?: string) => ReactNode
  off: ReactNode
  remove: ReactNode
  /** Questions, and what went wrong or is under way. */
  notes: ReactNode
}

type Callbacks = {
  onChanged: () => void
  onTurnedOff?: (result: TurnedOff) => void
  onDeleted?: (result: Deleted) => void
}

const isStarting = (setup: Setup): boolean => setup.start?.state === 'underWay'

/** Says it once a start has worked, however long it took. */
function useStartedNote({ state }: Setup): void {
  const { say } = useShared()
  const before = useRef(state)
  useEffect(() => {
    if (before.current === 'off' && state === 'on') say('Copying is on. Only new orders will be copied.')
    before.current = state
  }, [state, say])
}

/** All that can be done with a setup as a whole, the same on Overview and on its own page. */
export function useSetupControls(setup: Setup, { onChanged, onTurnedOff, onDeleted }: Callbacks): SetupControls {
  const { say } = useShared()
  const action = useAction()
  const [asking, setAsking] = useState<Asking | null>(null)
  useStartedNote(setup)
  const path = `/setups/${encodeURIComponent(setup.id)}`
  const open = openIn(setup.followers)

  const change = async (act: 'pause' | 'resume', text: string) => {
    const outcome = await action.run(() => send('POST', `${path}/${act}`))
    if (outcome && !outcome.failure) say(text)
    onChanged()
  }
  const turnOn = async () => {
    if (mayBeOpen(open)) {
      setAsking({ about: 'on', named: null })
      return
    }
    const outcome = await action.run(() => send('POST', `${path}/on`, { leaveOpen: false }))
    const named = heldBack(outcome?.failure)
    if (named) {
      action.forget()
      setAsking({ about: 'on', named })
    }
    onChanged()
  }
  const ask = (about: Asking['about']) => () => {
    // So that the question names what is open now.
    onChanged()
    setAsking({ about, named: null })
  }

  const button = (text: string, onClick: () => void, tone = '') => (
    <button type="button" className={`btn ${tone}`} aria-label={`${text} ${setup.name}`} disabled={action.isBusy} onClick={onClick}>{text}</button>
  )
  const next = (tone?: string): ReactNode => {
    if (isStarting(setup)) return null
    if (setup.state === 'on') return button('Pause', () => change('pause', 'Paused. New entries are not copied, exits still are.'), tone)
    if (setup.state === 'paused') return button('Resume', () => change('resume', 'Copying is on for new orders'), tone)
    return setup.state === 'off' ? button('Turn on', turnOn, tone) : null
  }
  const canTurnOff = setup.state === 'on' || setup.state === 'paused' || isStarting(setup)
  const canDelete = setup.state === 'off' && !isStarting(setup)

  const finish = (after?: () => void) => {
    setAsking(null)
    after?.()
    onChanged()
  }
  const close = () => setAsking(null)
  const questions: Record<Asking['about'], (named: OpenUnits[] | null) => ReactNode> = {
    on: (named) => (
      <OpenQuestion title={named || open.units.length > 0 ? 'Copied trades are still open' : 'Copied trades may still be open'} yes="Turn on anyway" open={open} named={named}
        about="Still open, copied before:"
        send={(leaveOpen) => send('POST', `${path}/on`, { leaveOpen })} onDone={() => finish()} onClose={close}>
        <p>If you turn this on, TradinX starts anew and will not exit these units. You would have to close them yourself.</p>
      </OpenQuestion>
    ),
    off: (named) => (
      <OpenQuestion title={`Turn off ${setup.name}?`} yes="Turn off" open={open} named={named}
        about="Open now, and nothing closes them by itself then:"
        send={(leaveOpen) => send<TurnedOff>('POST', `${path}/off`, { leaveOpen })}
        onDone={(result) => finish(() => onTurnedOff?.(result))} onClose={close}>
        <p>Nothing is copied any more, exits included. Open copied positions stay open and you close them yourself. To keep exits, use Pause.</p>
      </OpenQuestion>
    ),
    delete: (named) => (
      <OpenQuestion title="Delete this setup?" yes="Delete" isDanger open={open} named={named}
        about="Still open, copied before. TradinX will not close them:"
        send={(leaveOpen) => send<Deleted>('DELETE', path, { leaveOpen })}
        onDone={(result) => finish(() => onDeleted?.(result))} onClose={close}>
        <p>Its history stays.</p>
      </OpenQuestion>
    ),
  }

  return {
    next,
    off: canTurnOff && button('Turn off', ask('off')),
    remove: canDelete && button('Delete', ask('delete'), 'danger'),
    notes: (
      <>
        <Problem failure={action.failure} />
        <StartNote setup={setup} onAnyway={(named) => setAsking({ about: 'on', named })} />
        {asking && questions[asking.about](asking.named)}
      </>
    ),
  }
}

/** Kept by the service, so it is the same after a reload. */
function StartNote({ setup, onAnyway }: { setup: Setup; onAnyway: (named: OpenUnits[]) => void }) {
  if (setup.start === null) return null
  if (setup.start.state === 'underWay') {
    return <p className="notice" role="status"><span><b>Turning on.</b> This can take up to two minutes. It goes on when you close this page. Nothing is copied yet.</span></p>
  }
  const { error } = setup.start
  const named = error.reason === 'holdsCopied' ? (error.units ?? []) : null
  return (
    <div className="notice bad">
      <div>
        <p role="alert"><b>It was not turned on.</b> {error.text}</p>
        {error.units && <UnitList units={error.units} />}
      </div>
      {named && <button type="button" className="btn" onClick={() => onAnyway(named)}>Turn on anyway</button>}
    </div>
  )
}
