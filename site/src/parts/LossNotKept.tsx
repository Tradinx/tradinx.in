import { listText } from '../format.ts'
import { fullName, useShared } from '../shared.ts'

/** TradinX could not work out what these have made today, so their daily loss stop begins at 0 again. */
export function LossNotKept({ accounts }: { accounts: string[] }) {
  const known = useShared().accounts.value
  return <>What {listText(accounts.map((id) => fullName(known, id)))} has lost today does not count for its daily loss stop any more, because a price or the result of the day is missing.</>
}
