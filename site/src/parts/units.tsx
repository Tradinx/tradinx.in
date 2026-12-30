import type { Follower, OpenUnits } from '../api/types.ts'
import { listText, openText, unitsText } from '../format.ts'
import { fullName, useShared } from '../shared.ts'
import { NOT_KNOWN, PRODUCTS } from '../words.ts'

/** What is open in some accounts. An account that is not known is never taken for an empty one. */
export type Open = { units: OpenUnits[]; notKnownIn: string[] }

export const openIn = (followers: Pick<Follower, 'account' | 'open'>[]): Open => ({
  units: followers.flatMap((row) => row.open ?? []),
  notKnownIn: followers.filter((row) => row.open === null).map((row) => row.account),
})

export const mayBeOpen = ({ units, notKnownIn }: Open): boolean => units.length > 0 || notKnownIn.length > 0

const keyOf = (row: OpenUnits): string => JSON.stringify([row.account, row.product, row.instrument, row.units, row.isSold])
const keysOf = (units: OpenUnits[]): string => units.map(keyOf).sort().join()
export const areSameUnits = (a: OpenUnits[], b: OpenUnits[]): boolean => keysOf(a) === keysOf(b)
export const isSame = (a: Open, b: Open): boolean =>
  areSameUnits(a.units, b.units) && [...a.notKnownIn].sort().join() === [...b.notKnownIn].sort().join()

export const openSum = (open: OpenUnits[] | null): string => (open === null ? NOT_KNOWN : openText(open))

/** Said only where the same instrument is open in both, because the two are closed apart. */
function productText(row: OpenUnits, units: OpenUnits[]): string {
  const isInBoth = units.some((one) => one.account === row.account && one.instrument === row.instrument && one.product !== row.product)
  return isInBoth ? ` (${PRODUCTS.find(([product]) => product === row.product)?.[1] ?? row.product})` : ''
}

/** Names each open position with its account. */
export function UnitList({ units }: { units: OpenUnits[] }) {
  const accounts = useShared().accounts.value
  return (
    <ul className="units">
      {units.map((row) => (
        <li key={keyOf(row)}>
          <b>{unitsText(row)}{row.isSold && ' sold'}</b> of {row.name}{productText(row, units)} in {fullName(accounts, row.account)}
        </li>
      ))}
    </ul>
  )
}

/** Names what is open, and the accounts in which that is not known. */
export function OpenList({ open: { units, notKnownIn } }: { open: Open }) {
  const accounts = useShared().accounts.value
  return (
    <>
      <UnitList units={units} />
      {notKnownIn.length > 0 && (
        <p className="notice bad">
          <span><b>What is open in {listText(notKnownIn.map((id) => fullName(accounts, id)))} is not known.</b> <span>Check your broker’s app before you go on.</span></span>
        </p>
      )}
    </>
  )
}
