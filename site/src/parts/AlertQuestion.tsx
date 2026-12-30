import { type ReactNode, useState } from 'react'
import { send } from '../api/client.ts'
import type { ActDone, Alert } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { Dialog } from './Dialog.tsx'
import { type Misfit, misfitOf, MisfitNote } from './misfit.tsx'
import { Buttons, Problem } from './questions.tsx'

type AlertQuestionProps = {
  alert: Alert
  act: 'exit' | 'done' | 'stillThere'
  title: string
  yes: string
  /** Once the service has said that the numbers do not fit. */
  yesAnyway: string
  /** What it does. */
  about: (alert: Alert, isMisfit: boolean) => ReactNode
  onDone: (result: ActDone) => void
  onChanged: () => void
  onClose: () => void
}

type Shown = {
  /** The version that the user reads now. */
  alert: Alert
  /** What the service said against it, with its numbers. */
  misfit: Misfit | null
  isNew: boolean
}

/** What the user has read is what is sent. When the service answers with something newer, the user decides again. */
export function AlertQuestion({ alert, act, title, yes, yesAnyway, about, onDone, onChanged, onClose }: AlertQuestionProps) {
  const [shown, setShown] = useState<Shown>({ alert, misfit: null, isNew: false })
  const action = useAction()

  const onYes = async () => {
    const seen = { seen: shown.alert.seen, numbersSeen: shown.misfit?.numbers ?? null }
    const [path, body] = act === 'stillThere' ? ['done', { ...seen, stillThere: true }] : [act, seen]
    const outcome = await action.run(() => send<ActDone>('POST', `/alerts/${encodeURIComponent(alert.id)}/${path}`, body))
    if (outcome === null) return
    if (!outcome.failure) {
      onDone(outcome.value)
      return
    }
    const { error } = outcome.failure
    onChanged()
    if (error.reason === 'changed' && error.alert) {
      action.forget()
      setShown({ alert: error.alert, misfit: null, isNew: true })
    }
    const misfit = misfitOf(error, shown.misfit)
    if (misfit) {
      action.forget()
      setShown({ ...shown, misfit, isNew: false })
    }
  }

  const { misfit, isNew } = shown
  return (
    <Dialog title={title} isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={misfit ? yesAnyway : yes} action={action} onYes={onYes} onClose={onClose} />}>
      {isNew && <p className="notice bad" role="alert"><b>This alert has changed.</b> Read it again before you go on.</p>}
      <p><b>{shown.alert.title}.</b> {shown.alert.text}</p>
      {misfit && <MisfitNote misfit={misfit} />}
      <p>{about(shown.alert, misfit !== null)}</p>
      <Problem failure={action.failure} />
    </Dialog>
  )
}
