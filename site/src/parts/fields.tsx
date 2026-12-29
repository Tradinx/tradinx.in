import { type ReactNode, useId } from 'react'
import { errorsOf, isSizeOk, type LimitName, type Limits, limitErrors, PREVIEW_LOTS, previewLots, type RuleErrors, type Rules, type SizeDraft } from '../draft.ts'
import { lotsText } from '../format.ts'
import { PRODUCTS, SEGMENTS } from '../words.ts'

type NumberFieldProps = {
  label: string
  value: string
  onChange: (value: string) => void
  step: string
  unit?: string
  error?: string | undefined
}

/** Browsers give `.5` as it was typed. The API wants `0.5`. */
const whole = (text: string): string => (text.startsWith('.') ? `0${text}` : text)

export function NumberField({ label, value, onChange, step, unit, error }: NumberFieldProps) {
  const id = useId()
  const input = (
    <input type="number" id={id} min="0" step={step} value={value} aria-invalid={error !== undefined}
      aria-describedby={error && `${id}-error`} onChange={(event) => onChange(whole(event.target.value))} />
  )
  return (
    <div>
      <label htmlFor={id}>{label}{unit && <span className="sr"> in {unit}</span>}</label>
      {unit ? <span className="unit">{input}<i aria-hidden="true">{unit}</i></span> : input}
      {error && <small className="field-error" id={`${id}-error`}>{error}</small>}
    </div>
  )
}

const LIMITS: [name: LimitName, label: string, unit: string, step: string][] = [
  ['maxLots', 'Max open lots', 'lots', '1'],
  ['dailyLoss', 'Daily loss stop', '₹', '500'],
  ['maxDelaySecs', 'Skip entry if later than', 'seconds', '1'],
  ['maxGapPct', 'Skip entry if price moved over', '%', '0.1'],
]

type FieldsProps<T> = { value: T; onChange: (value: T) => void }

export function LimitFields<T extends Limits>({ value, onChange }: FieldsProps<T>) {
  const errors = limitErrors(value)
  return (
    <div className="limits">
      {LIMITS.map(([name, label, unit, step]) => (
        <NumberField key={name} label={label} unit={unit} step={step} value={value[name]} error={errors[name]}
          onChange={(text) => onChange({ ...value, [name]: text })} />
      ))}
    </div>
  )
}

const toggled = <T,>(list: T[], item: T, isOn: boolean): T[] => (isOn ? [...list, item] : list.filter((row) => row !== item))

type ChecksProps<T> = { title: string; items: [T, string][]; chosen: T[]; error: string | undefined; onChange: (chosen: T[]) => void }

const Checks = <T extends string>({ title, items, chosen, error, onChange }: ChecksProps<T>) => (
  <fieldset>
    <legend>{title}</legend>
    {items.map(([item, text]) => (
      <label key={item} className="check">
        <input type="checkbox" checked={chosen.includes(item)} onChange={(event) => onChange(toggled(chosen, item, event.target.checked))} />{text}
      </label>
    ))}
    {error && <small className="field-error" role="alert">{error}</small>}
  </fieldset>
)

/** The limits and what to copy. */
export function RuleFields({ value, onChange }: FieldsProps<Rules>) {
  const errors: RuleErrors = errorsOf(value)
  return (
    <>
      <LimitFields value={value} onChange={onChange} />
      <div className="kinds">
        <Checks title="What to copy" items={SEGMENTS} chosen={value.segments} error={errors.segments} onChange={(segments) => onChange({ ...value, segments })} />
        <Checks title="Order types" items={PRODUCTS} chosen={value.products} error={errors.products} onChange={(products) => onChange({ ...value, products })} />
      </div>
    </>
  )
}

export function SizeFields({ value, onChange }: FieldsProps<SizeDraft>) {
  const id = useId()
  const isFixed = value.by === 'fixedLots'
  const error = isFixed ? 'A whole number above 0' : 'A number above 0'
  return (
    <>
      <div>
        <label htmlFor={id}>Size by</label>
        <select id={id} value={value.by} onChange={(event) => onChange({ by: event.target.value === 'fixedLots' ? 'fixedLots' : 'multiplier', amount: '1' })}>
          <option value="multiplier">Multiplier</option>
          <option value="fixedLots">Fixed lots</option>
        </select>
      </div>
      <NumberField label={isFixed ? 'Lots' : 'Times the lead'} step={isFixed ? '1' : '0.1'} value={value.amount}
        error={isSizeOk(value) ? undefined : error} onChange={(amount) => onChange({ ...value, amount })} />
    </>
  )
}

export function SizePreview({ size }: { size: SizeDraft }): ReactNode {
  const lots = previewLots(size)
  return <p>Lead buys {lotsText(PREVIEW_LOTS)}, this account {lots > 0 ? <>buys <b>{lotsText(lots)}</b></> : <b>skips it</b>}</p>
}
