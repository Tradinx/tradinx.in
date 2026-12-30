import { type ReactNode, useEffect, useRef } from 'react'
import { go, usePlace } from '../route.tsx'
import { once } from './once.ts'
import { FollowersStep, isStepDone, LeadStep, LimitsStep, ReviewStep, SizeStep, STEP_NAMES, type StepProps } from './steps.tsx'

const VIEWS = [LeadStep, FollowersStep, SizeStep, LimitsStep, ReviewStep]
const LAST = STEP_NAMES.length - 1

type WizardProps = StepProps & {
  title: string
  /** The step without one in the address. */
  first: number
  /** On the last step. */
  finish: { text: string; tone: string; isDisabled: boolean; onClick: () => void }
  notes: ReactNode
}

const titles = (isEditing: boolean): string[] => [
  isEditing ? 'The lead stays the same' : 'Which account do you trade in?',
  'Which accounts should copy it?',
  'How much should each account trade?',
  'When should copying hold back?',
  isEditing ? 'Check and save' : 'Check and turn on',
]

/** The step is in the address, so that back and a reload keep it. It never opens one that is not reached yet. */
function useStep(first: number, reached: number): [number, (step: number) => void] {
  const { path, query } = usePlace()
  const wanted = Number(query.get('step') ?? first + 1) - 1
  const step = Number.isInteger(wanted) ? Math.min(Math.max(wanted, 0), reached) : first
  return [step, (next) => go(`${path}?step=${next + 1}`)]
}

export function Wizard({ title, first, finish, notes, ...props }: WizardProps) {
  const firstOpen = STEP_NAMES.findIndex((_, i) => !isStepDone(i, props))
  const [step, setStep] = useStep(first, firstOpen === -1 ? LAST : firstOpen)
  const heading = useRef<HTMLHeadingElement>(null)
  const before = useRef(step)
  useEffect(() => {
    if (before.current === step) return
    before.current = step
    window.scrollTo(0, 0)
    heading.current?.focus()
  }, [step])
  const View = VIEWS[step] ?? LeadStep
  const isDone = isStepDone(step, props)
  return (
    <>
      <div className="head"><h1>{title}</h1></div>
      <ol className="steps">
        {STEP_NAMES.map((name, i) => (
          <li key={name}><button type="button" aria-current={i === step ? 'step' : undefined} disabled={i > step} onClick={() => setStep(i)}>{name}</button></li>
        ))}
      </ol>
      <section className="panel wizard">
        <h2 ref={heading} tabIndex={-1}>{titles(props.own !== null)[step]}</h2>
        <View {...props} />
        {notes}
        <div className="row end">
          <button type="button" className="btn" disabled={step === 0} onClick={() => setStep(step - 1)}>Back</button>
          {step === LAST
            ? <button type="button" className={`btn ${finish.tone}`} disabled={!isDone || finish.isDisabled} onClick={once(finish.onClick)}>{finish.text}</button>
            : <button type="button" className="btn solid" disabled={!isDone} onClick={once(() => setStep(step + 1))}>Continue</button>}
        </div>
      </section>
    </>
  )
}
