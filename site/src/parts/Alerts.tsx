import { type ReactNode, useState } from 'react'
import type { ActDone, Alert, AlertAct } from '../api/types.ts'
import { since } from '../format.ts'
import { BrokersLink, LoginLink } from '../links.tsx'
import { fullName, nameOf, useNow, useShared } from '../shared.ts'
import { doneText, STILL_THERE_TEXT, withDoubt } from '../words.ts'
import { AlertQuestion } from './AlertQuestion.tsx'

const MINUTE = 60_000

type AlertsProps = {
  /** Which of them belong here. */
  isHere?: (alert: Alert) => boolean
  /** For what an alert may have changed on the page. */
  onChanged: () => void
}

/** The open alerts, in the order of the API: urgent ones first. */
export function Alerts({ isHere = () => true, onChanged }: AlertsProps) {
  const { alerts } = useShared()
  if (alerts.value === null) {
    return (
      <p className="notice bad" role="alert">
        <span><b>The alerts could not be loaded.</b> There may be some about open positions. Check your broker’s app if you are not sure.</span>
      </p>
    )
  }
  const here = alerts.value.filter(isHere)
  if (here.length === 0) return null
  const refresh = () => {
    alerts.refresh()
    onChanged()
  }
  return (
    <section aria-label="Alerts">
      <ul className="alerts">{here.map((alert) => <AlertCard key={alert.id} alert={alert} onChanged={refresh} />)}</ul>
    </section>
  )
}

function AlertCard({ alert, onChanged }: { alert: Alert; onChanged: () => void }) {
  const { accounts, say } = useShared()
  const now = useNow(MINUTE)
  const [asking, setAsking] = useState<'exit' | 'done' | 'stillThere' | null>(null)
  const close = () => setAsking(null)
  const aboutExit = ({ kind, account }: Alert, isMisfit: boolean) => {
    const where = account === null ? '' : fullName(accounts.value, account)
    const exit = kind === 'coverMissing'
      ? `This buys back the sold units without cover${where && ` in ${where}`} at market price.`
      : `This sends the exit${where && ` to ${where}`} again at market price.`
    // When the numbers do not fit, nobody knows whose units the exit would close.
    return `${exit} ${isMisfit ? 'It may then close units that are your own. Check your broker’s app first.' : 'Only what was copied is closed.'}`
  }
  const finish = (text: string) => ({ inDoubt }: ActDone) => {
    close()
    say(withDoubt(text, inDoubt))
    onChanged()
  }
  const broker = alert.account === null ? 'your broker' : nameOf(accounts.value, alert.account).name
  const buttons: Record<AlertAct, ReactNode> = {
    exit: <button type="button" className="btn solid" onClick={() => setAsking('exit')}>Exit now</button>,
    done: <button type="button" className="btn" onClick={() => setAsking('done')}>Mark as done</button>,
    stillThere: <button type="button" className="btn" onClick={() => setAsking('stillThere')}>They are still there</button>,
    brokerLogin: <BrokersLink className="btn">Log in to {broker}</BrokersLink>,
    cirrusLogin: <LoginLink className="btn solid" />,
  }
  return (
    <li className={`alert ${alert.isUrgent ? 'bad' : 'warn'}`}>
      <div><h3>{alert.title}</h3><p>{alert.text}</p><small>Since {since(alert.since, now)}</small></div>
      {alert.can.length > 0 && <div className="row">{alert.can.map((act) => <span key={act}>{buttons[act]}</span>)}</div>}
      {asking === 'exit' && (
        <AlertQuestion alert={alert} act="exit" title="Exit now?" yes="Exit now" yesAnyway="Exit anyway" about={aboutExit}
          onClose={close} onChanged={onChanged} onDone={finish('The exit is on its way. The alert goes away when it is done.')} />
      )}
      {asking === 'done' && (
        <AlertQuestion alert={alert} act="done" title="Mark this as done?" yes="Mark as done" yesAnyway="Mark as done anyway" about={(shown) => doneText(shown.kind)}
          onClose={close} onChanged={onChanged} onDone={finish('Marked as done')} />
      )}
      {asking === 'stillThere' && (
        <AlertQuestion alert={alert} act="stillThere" title="Are these units still there?" yes="They are still there" yesAnyway="They are still there" about={() => STILL_THERE_TEXT}
          onClose={close} onChanged={onChanged} onDone={finish('Nothing was changed. These units still count as copied.')} />
      )}
    </li>
  )
}
