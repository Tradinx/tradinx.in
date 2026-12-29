import { type ReactNode, useState } from 'react'
import type { ApiFailure } from '../api/client.ts'
import type { OpenUnits } from '../api/types.ts'
import { type Action, type Outcome, useAction } from '../api/useAction.ts'
import { Dialog } from './Dialog.tsx'
import { isSame, mayBeOpen, type Open, OpenList } from './units.tsx'

type ButtonsProps = { yes: string; isDanger?: boolean | undefined; action: Action; onYes: () => void; onClose: () => void }

export const Buttons = ({ yes, isDanger, action, onYes, onClose }: ButtonsProps) => (
  <>
    <button type="button" className="btn" disabled={action.isBusy} onClick={onClose}>Cancel</button>
    <button type="button" className={`btn ${isDanger ? 'danger' : 'solid'}`} disabled={action.isBusy} onClick={onYes}>
      {action.isBusy ? 'One moment' : yes}
    </button>
  </>
)

export const Problem = ({ failure }: { failure: ApiFailure | null }) =>
  failure && <p className="notice bad" role="alert">{failure.error.text}</p>

type ConfirmProps<T> = {
  title: string
  yes: string
  isDanger?: boolean
  children: ReactNode
  send: () => Promise<T>
  onDone: (value: T) => void
  onClose: () => void
}

/** Asks once and sends once. */
export function Confirm<T>({ title, yes, isDanger, children, send, onDone, onClose }: ConfirmProps<T>) {
  const action = useAction()
  const onYes = async () => {
    const outcome = await action.run(send)
    if (outcome && !outcome.failure) onDone(outcome.value)
  }
  return (
    <Dialog title={title} isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={yes} isDanger={isDanger} action={action} onYes={onYes} onClose={onClose} />}>
      {children}
      <Problem failure={action.failure} />
    </Dialog>
  )
}

/** Units that TradinX refused to leave open without being asked. */
export const heldBack = (failure: ApiFailure | undefined): OpenUnits[] | null =>
  failure?.error.reason === 'holdsCopied' ? (failure.error.units ?? []) : null

type OpenQuestionProps<T> = {
  title: string
  yes: string
  isDanger?: boolean
  children: ReactNode
  /** What the page shows as open. It goes on while the question is there. */
  open: Open
  /** What TradinX has named already, when it was asked before. */
  named?: OpenUnits[] | null
  /** What becomes of the open units, before their names. */
  about: string
  send: (leaveOpen: boolean) => Promise<T>
  onDone: (value: T) => void
  onClose: () => void
}

type Asked = {
  /** What the user is asked about now. */
  about: Open
  /** What the page showed when the user was asked. */
  known: Open
  /** True when TradinX itself said that something is open. */
  isHeld: boolean
  isNew: boolean
}

const heldOpen = (units: OpenUnits[]): Open => ({ units, notKnownIn: [] })

/** Names what is open and asks about exactly that. When it changes meanwhile, it asks again. */
export function OpenQuestion<T>({ title, yes, isDanger, children, open, named = null, about, send, onDone, onClose }: OpenQuestionProps<T>) {
  const [asked, setAsked] = useState<Asked>(() => ({ about: named ? heldOpen(named) : open, known: open, isHeld: named !== null, isNew: false }))
  const action = useAction()
  const hasOpen = asked.isHeld || mayBeOpen(asked.about)

  const onYes = async () => {
    if (!isSame(asked.known, open)) {
      setAsked({ about: open, known: open, isHeld: false, isNew: true })
      return
    }
    const outcome: Outcome<T> | null = await action.run(() => send(hasOpen))
    if (outcome === null) return
    if (!outcome.failure) {
      onDone(outcome.value)
      return
    }
    const units = heldBack(outcome.failure)
    if (units === null) return
    action.forget()
    setAsked({ about: heldOpen(units), known: open, isHeld: true, isNew: true })
  }

  return (
    <Dialog title={title} isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={yes} isDanger={isDanger} action={action} onYes={onYes} onClose={onClose} />}>
      {children}
      {asked.isNew && <p className="notice bad" role="alert"><b>What is open has changed.</b> Check it again before you go on.</p>}
      {asked.about.units.length > 0 && <p>{about}</p>}
      {asked.isHeld && !mayBeOpen(asked.about) && <p><b>Which units these are is not known.</b> Check your broker’s app.</p>}
      <OpenList open={asked.about} />
      <Problem failure={action.failure} />
    </Dialog>
  )
}
