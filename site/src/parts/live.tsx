import type { ReactNode } from 'react'
import type { Live } from '../api/useLive.ts'
import { ageText, asOf } from '../format.ts'
import { useNow } from '../shared.ts'
import { Loading } from './basics.tsx'

type AnyLive = Live<unknown>

/** Later than this, the values are named as old, also while an answer may still come. */
const OLD_MS = 20_000
const TICK_MS = 1000

const NO_ANSWER = 'TradinX does not answer.'
const GOES_ON = 'Setups that are on do not need this page to be open.'

export const isPending = (live: AnyLive): boolean => live.value === null && live.failure === null

export const LoadFailed = ({ live }: { live: AnyLive }) => (
  <div className="blank" role="alert">
    <h1>This page could not load</h1>
    <p>{live.failure?.isAnswered ? live.failure.error.text : 'TradinX did not answer.'} {GOES_ON}</p>
    <button type="button" className="btn solid" onClick={live.refresh}>Try again</button>
  </div>
)

/** Says how old the values of the page are when no new ones come. */
export function OldValues({ lives }: { lives: AnyLive[] }) {
  const now = useNow(TICK_MS)
  const old = lives.filter((live) => live.at !== null && (live.failure !== null || now - live.at > OLD_MS))
  if (old.length === 0) return null
  const at = Math.min(...old.map((live) => live.at ?? now))
  const answered = old.find((live) => live.failure?.isAnswered)?.failure
  return (
    <div className="notice bad">
      <div>
        <p role="status">
          <b>{answered ? answered.error.text : NO_ANSWER}</b> This page shows what was known at {asOf(new Date(at).toISOString(), now)}. It may have changed since.
        </p>
        <small>{ageText(now - at)}. {GOES_ON}</small>
      </div>
    </div>
  )
}

/** `children` with the values, or why there are none. */
export function Loaded<T>({ live, also = [], children }: { live: Live<T>; also?: AnyLive[]; children: (value: T) => ReactNode }) {
  if (live.value === null) return live.failure ? <LoadFailed live={live} /> : <Loading />
  if (also.some(isPending)) return <Loading />
  return <>{children(live.value)}</>
}
