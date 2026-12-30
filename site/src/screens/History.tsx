import { type ReactNode, useEffect, useId, useState } from 'react'
import { get } from '../api/client.ts'
import type { Copy, CopyPage, CopyState } from '../api/types.ts'
import { type Live, useLive } from '../api/useLive.ts'
import { dayText, indiaDay } from '../format.ts'
import { ALWAYS_MS } from '../pace.ts'
import { CopyTable } from '../parts/CopyTable.tsx'
import { Loaded, OldValues } from '../parts/live.tsx'
import { Page } from '../parts/Page.tsx'
import { go, PATHS, usePlace } from '../route.tsx'
import { fullName, useShared } from '../shared.ts'
import { COPY_STATES, copyTag, isCopyState } from '../words.ts'

type Filter = { day: string; account: string | null; state: CopyState | null }
const DAY = /^\d{4}-\d{2}-\d{2}$/

/** Whatever the address says, the filter is one that the API can read. */
function filterOf(query: URLSearchParams, today: string): Filter {
  const [day, state] = [query.get('day') ?? '', query.get('state')]
  const isDay = DAY.test(day) && !Number.isNaN(Date.parse(day)) && day <= today
  return { day: isDay ? day : today, account: query.get('account'), state: isCopyState(state) ? state : null }
}

function queryOf({ day, account, state }: Filter): URLSearchParams {
  const fields = [['day', day], ['account', account], ['state', state]].filter((row): row is [string, string] => Boolean(row[1]))
  return new URLSearchParams(fields)
}

/** All pages that are shown are asked for again, because an older copy can still change. */
async function askPages(filter: Filter, pages: number, signal: AbortSignal): Promise<CopyPage> {
  const ask = async (left: number, before: string | null): Promise<CopyPage> => {
    const query = queryOf(filter)
    if (before !== null) query.set('before', before)
    const page = await get<CopyPage>(`/copies?${query}`, signal)
    if (left <= 1 || page.next === null) return page
    const rest = await ask(left - 1, page.next)
    return { rows: [...page.rows, ...rest.rows], next: rest.next }
  }
  return ask(pages, null)
}

export function History() {
  const { query } = usePlace()
  const { accounts } = useShared()
  const today = indiaDay(Date.now())
  const filter = filterOf(query, today)
  const { live, showMore } = useCopies(filter)
  const { rows = [], next = null } = live.value ?? {}
  return (
    <Page title="History">
      <h1>History</h1>
      <Filters filter={filter} today={today}>
        <p role="status">{rows.length > 0 && `${countText(rows, next !== null)} on ${dayText(filter.day)}`}</p>
      </Filters>
      <Loaded live={live} also={[accounts]}>
        {() => (
          <>
            <OldValues lives={[live]} />
            {rows.length === 0 ? <Nothing filter={filter} /> : <CopyTable name="Copies" copies={rows} />}
            {next !== null && <p><button type="button" className="btn" onClick={showMore}>Show more</button></p>}
          </>
        )}
      </Loaded>
      <small>History is kept for 2 years.</small>
    </Page>
  )
}

/** Another filter begins with one page again. */
function useCopies(filter: Filter): { live: Live<CopyPage>; showMore: () => void } {
  const key = queryOf(filter).toString()
  const [shown, setShown] = useState({ key, pages: 1 })
  const pages = shown.key === key ? shown.pages : 1
  const live = useLive(key, (signal) => askPages(filter, pages, signal), ALWAYS_MS)
  const { refresh } = live
  useEffect(() => {
    if (pages > 1) refresh()
  }, [pages, refresh])
  return { live, showMore: () => setShown({ key, pages: pages + 1 }) }
}

const countText = (rows: Copy[], hasMore: boolean): string => {
  const orders = `${rows.length} ${rows.length === 1 ? 'order' : 'orders'}`
  return hasMore ? `The newest ${orders}` : orders
}

const Nothing = ({ filter: { day, account, state } }: { filter: Filter }) => (
  <p className="empty">{account || state ? 'No orders match. Try another account or result.' : `Nothing was copied on ${dayText(day)}.`}</p>
)

function Filters({ filter, today, children }: { filter: Filter; today: string; children: ReactNode }) {
  const { accounts } = useShared()
  const known = (accounts.value ?? []).map((row) => row.id)
  // An account that is gone from Cirrus still has its history.
  const ids = filter.account === null || known.includes(filter.account) ? known : [...known, filter.account]
  const change = (edit: Partial<Filter>) => {
    const next = { ...filter, ...edit }
    const query = queryOf(next)
    if (next.day === today) query.delete('day')
    go(query.size > 0 ? `${PATHS.history}?${query}` : PATHS.history, 'replace')
  }
  return (
    <div className="filters">
      <Field label="Day">{(id) => <input id={id} type="date" max={today} value={filter.day} onChange={(event) => event.target.value && change({ day: event.target.value })} />}</Field>
      <Field label="Account">
        {(id) => (
          <select id={id} value={filter.account ?? ''} onChange={(event) => change({ account: event.target.value || null })}>
            <option value="">All accounts</option>
            {ids.map((row) => <option key={row} value={row}>{fullName(accounts.value, row)}</option>)}
          </select>
        )}
      </Field>
      <Field label="Result">
        {(id) => (
          <select id={id} value={filter.state ?? ''} onChange={(event) => change({ state: isCopyState(event.target.value) ? event.target.value : null })}>
            <option value="">All results</option>
            {COPY_STATES.map((row) => <option key={row} value={row}>{copyTag(row).text}</option>)}
          </select>
        )}
      </Field>
      {children}
    </div>
  )
}

function Field({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId()
  return <div><label htmlFor={id}>{label}</label>{children(id)}</div>
}
