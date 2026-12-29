import { useState } from 'react'
import { send } from '../api/client.ts'
import type { Alert, OpenUnits } from '../api/types.ts'
import { useAction } from '../api/useAction.ts'
import { doneText } from '../words.ts'
import { Dialog } from './Dialog.tsx'
import { Buttons, Problem } from './questions.tsx'
import { UnitList } from './units.tsx'

type DoneQuestionProps = {
  alert: Alert
  onDone: () => void
  onChanged: () => void
  onClose: () => void
}

type Shown = {
  /** The version that the user reads now. */
  alert: Alert
  /** What the service said against it, with its numbers. */
  misfit: { text: string; units: OpenUnits[] } | null
  isNew: boolean
}

/** What the user has read is what is sent. When the service answers with something newer, the user decides again. */
export function DoneQuestion({ alert, onDone, onChanged, onClose }: DoneQuestionProps) {
  const [shown, setShown] = useState<Shown>({ alert, misfit: null, isNew: false })
  const action = useAction()

  const onYes = async () => {
    const body = { seen: shown.alert.seen, numbersSeen: shown.misfit !== null }
    const outcome = await action.run(() => send('POST', `/alerts/${encodeURIComponent(alert.id)}/done`, body))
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
      setShown({ ...shown, misfit: { text: error.text, units: error.units ?? [] }, isNew: false })
    }
  }

  const { misfit, isNew } = shown
  return (
    <Dialog title="Mark this as done?" isBusy={action.isBusy} onClose={onClose}
      buttons={<Buttons yes={misfit ? 'Mark as done anyway' : 'Mark as done'} action={action} onYes={onYes} onClose={onClose} />}>
      {isNew && <p className="notice bad" role="alert"><b>This alert has changed.</b> Read it again before you go on.</p>}
      <p><b>{shown.alert.title}.</b> {shown.alert.text}</p>
      {misfit && <div className="notice bad" role="alert"><div><b>This does not fit.</b> {misfit.text}<UnitList units={misfit.units} /></div></div>}
      <p>{doneText(shown.alert.kind)}</p>
      <Problem failure={action.failure} />
    </Dialog>
  )
}
