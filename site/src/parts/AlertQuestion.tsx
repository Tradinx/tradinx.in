import { type ReactNode, useState } from 'react'
import { send } from '../api/client.ts'
import type { Alert, OpenUnits } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { Dialog } from './Dialog.tsx'
import { Buttons, Problem } from './questions.tsx'
import { UnitList } from './units.tsx'

type AlertQuestionProps = {
  alert: Alert
  act: 'exit' | 'done'
  title: string
  yes: string
  /** Once the service has said that the numbers do not fit. */
  yesAnyway: string
  /** What it does. */
  about: (alert: Alert, isMisfit: boolean) => ReactNode
  onDone: () => void
  onChanged: () => void
  onClose: () => void
}

type Shown = {
  /** The version that the user reads now. */
  alert: Alert
  /** What the service said against it, with its numbers. */
  misfit: { text: string; units: OpenUnits[]; numbers: string | null; isAgain: boolean } | null
  isNew: boolean
}

/** What the user has read is what is sent. When the service answers with something newer, the user decides again. */
export function AlertQuestion({ alert, act, title, yes, yesAnyway, about, onDone, onChanged, onClose }: AlertQuestionProps) {
  const [shown, setShown] = useState<Shown>({ alert, misfit: null, isNew: false })
  const action = useAction()

  const onYes = async () => {
    const body = { seen: shown.alert.seen, numbersSeen: shown.misfit?.numbers ?? null }
    const outcome = await action.run(() => send('POST', `/alerts/${encodeURIComponent(alert.id)}/${act}`, body))
    if (outcome === null) return
    if (!outcome.failure) {
      onDone()
      return
    }
    const { error } = outcome.failure
    onChanged()
    if (error.reason === 'changed' && error.alert) {
      action.forget()
      setShown({ alert: error.alert, misfit: null, isNew: true })
    }
    if (error.reason === 'doesNotFit') {
      action.forget()
      const misfit = { text: error.text, units: error.units ?? [], numbers: error.numbers ?? null, isAgain: shown.misfit !== null }
      setShown({ ...shown, misfit, isNew: false })
    }
  }

  const { misfit, isNew } = shown
  return (
    <Dialog title={title} isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={misfit ? yesAnyway : yes} action={action} onYes={onYes} onClose={onClose} />}>
      {isNew && <p className="notice bad" role="alert"><b>This alert has changed.</b> Read it again before you go on.</p>}
      <p><b>{shown.alert.title}.</b> {shown.alert.text}</p>
      {misfit && <div className="notice bad" role="alert"><div><b>{misfit.isAgain ? 'The numbers have changed.' : 'This does not fit.'}</b> {misfit.text}<UnitList units={misfit.units} /></div></div>}
      <p>{about(shown.alert, misfit !== null)}</p>
      <Problem failure={action.failure} />
    </Dialog>
  )
}
