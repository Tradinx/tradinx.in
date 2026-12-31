import { type ReactNode, useId } from 'react'
import {
  COMBINE_SECS, errorsOf, isCombineOk, isSizeOk, type LimitName, type Limits, limitErrors, PREVIEW_LOTS, previewLots, RECOMMENDED_COMBINE_SECS, type RuleErrors, type Rules, type SizeDraft,
} from '../draft.ts'
import { lotsText } from '../format.ts'
import { PRODUCTS, SEGMENTS } from '../words.ts'

type NumberFieldProps = {
  label: string
  value: string
  onChange: (value: string) => void
  unit?: string
  error?: string | undefined
  /** What an empty field means. Without it, the field must be filled in. */
  whenEmpty?: string
}

/** The API wants `0.5` for `.5`. */
const whole = (text: string): string => (text.startsWith('.') ? `0${text}` : text)

export function NumberField({ label, value, onChange, unit, error, whenEmpty }: NumberFieldProps) {
  const id = useId()
  // Not of the type number: the mouse wheel would change it unseen.
  const input = (
    <input type="text" inputMode="decimal" id={id} value={value} placeholder={whenEmpty} aria-invalid={error !== undefined}
      aria-describedby={error && `${id}-error`} onChange={(event) => onChange(whole(event.target.value))} />
  )
  return (
    <div>
      <label htmlFor={id}>{label}{unit && <span className="sr"> in {unit}</span>}{whenEmpty && <span className="optional"> (optional)</span>}</label>
      {unit ? <span className="unit">{input}<i aria-hidden="true">{unit}</i></span> : input}
      {error && <small className="field-error" id={`${id}-error`}>{error}</small>}
    </div>
  )
}

const LIMITS: [name: LimitName, label: string, unit: string][] = [
  ['maxLots', 'Max open lots', 'lots'],
  ['dailyLoss', 'Daily loss stop', '₹'],
  ['maxDelaySecs', 'Skip entry if later than', 'seconds'],
  ['maxGapPct', 'Skip entry if price moved over', '%'],
]

type FieldsProps<T> = { value: T; onChange: (value: T) => void }

export function LimitFields<T extends Limits>({ value, onChange }: FieldsProps<T>) {
  const errors = limitErrors(value)
  return (
    <div className="limits">
      <p className="limits-note"><b>All limits are optional.</b> Leave a field empty for no limit.</p>
      {LIMITS.map(([name, label, unit]) => (
        <NumberField key={name} label={label} unit={unit} value={value[name]} error={errors[name]} whenEmpty="No limit"
          onChange={(text) => onChange({ ...value, [name]: text })} />
      ))}
      <p className="limits-note">The price may always move by at least one price step, however small this limit is. Without a price limit, entries go out at the market price.</p>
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
      <p className="limits-note">“Carry forward” also copies stocks that are kept overnight. Selling them on a later day needs your DDPI or TPIN at the broker.</p>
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
      <NumberField label={isFixed ? 'Lots' : 'Times the lead'} value={value.amount}
        error={isSizeOk(value) ? undefined : error} onChange={(amount) => onChange({ ...value, amount })} />
    </>
  )
}

/** Null: off. */
export function CombineFields({ value, onChange }: FieldsProps<string | null>) {
  const { shortest, longest } = COMBINE_SECS
  return (
    <fieldset className="combine">
      <legend>Split orders</legend>
      <p>Exchanges limit the size of one order, so a big order goes out in pieces. Normally each piece is copied with an order of its own, and more orders can mean more brokerage.</p>
      <p>Example: you buy 3,000 in the lead and it goes out as 3 orders of 1,000. At 0.06 times the lead, this places one order of 180 instead of 3 orders of 60.</p>
      <label className="check">
        <input type="checkbox" checked={value !== null} onChange={(event) => onChange(event.target.checked ? RECOMMENDED_COMBINE_SECS : null)} />
        Combine split orders into one (optional)
      </label>
      {value !== null && (
        <>
          <NumberField label="Wait for more pieces" unit="seconds" value={value} onChange={onChange}
            error={isCombineOk(value) ? undefined : `${shortest} to ${longest} seconds`} />
          <p><b>Recommended: {RECOMMENDED_COMBINE_SECS} seconds.</b> TradinX waits this long after the first fill, adds up what has filled, and copies it with one order. Entries and exits both go out this much later, so the price can move a little.</p>
          <p>All orders for the same instrument and side that fill in this time count as one, also those that you placed separately.</p>
        </>
      )}
    </fieldset>
  )
}

export function SizePreview({ size }: { size: SizeDraft }): ReactNode {
  const lots = previewLots(size)
  return <p>Lead buys {lotsText(PREVIEW_LOTS)}, this account {lots > 0 ? <>buys <b>{lotsText(lots)}</b></> : <b>skips it</b>}</p>
}
