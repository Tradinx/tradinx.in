import type { OpenUnits } from '../api/types.ts'
import { unitsText } from '../format.ts'
import { fullName, useShared } from '../shared.ts'

/** Names each open position with its account. */
export function UnitList({ units }: { units: OpenUnits[] }) {
  const accounts = useShared().accounts.value
  return (
    <ul className="units">
      {units.map((row, i) => (
        // Two products of one instrument look the same here, so only the place is unique.
        <li key={i}>
          <b>{unitsText(row)}{row.isSold && ' sold'}</b> of {row.name} in {fullName(accounts, row.account)}
        </li>
      ))}
    </ul>
  )
}

const keyOf = (row: OpenUnits): string => JSON.stringify([row.account, row.instrument, row.units, row.isSold])

export const isSame = (a: OpenUnits[], b: OpenUnits[]): boolean =>
  a.length === b.length && a.map(keyOf).sort().join() === b.map(keyOf).sort().join()

export const openOf = (setup: { followers: { open: OpenUnits[] }[] }): OpenUnits[] => setup.followers.flatMap((row) => row.open)
