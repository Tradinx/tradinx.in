import type { ApiError, OpenUnits } from '../api/types.ts'
import { UnitList } from './units.tsx'

/** What the account holds does not fit with what was copied. The user decides with these numbers in view. */
export type Misfit = { text: string; units: OpenUnits[]; numbers: string | null; isAgain: boolean }

/** `before` is what the user has just said yes to. */
export const misfitOf = (error: ApiError, before: Misfit | null): Misfit | null =>
  error.reason === 'doesNotFit'
    ? { text: error.text, units: error.units ?? [], numbers: error.numbers ?? null, isAgain: before !== null }
    : null

export const MisfitNote = ({ misfit }: { misfit: Misfit }) => (
  <div className="notice bad" role="alert">
    <div><b>{misfit.isAgain ? 'The numbers have changed.' : 'This does not fit.'}</b> {misfit.text}<UnitList units={misfit.units} /></div>
  </div>
)
