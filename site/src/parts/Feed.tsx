import { useState } from 'react'
import type { Copy } from '../api/types.ts'
import { clock, copiedText, price, unitsText } from '../format.ts'
import { nameOf, useShared } from '../shared.ts'
import { copyTag, copyWhy, sideText } from '../words.ts'
import { Tag } from './basics.tsx'
import { copyDelay, copyPrice } from './CopyTable.tsx'

/** The copies of each fill of the lead together, the newest fill first. */
export function byFill(copies: Copy[]): Copy[][] {
  const ids = [...new Set(copies.map((row) => row.leadFill))]
  return ids.map((id) => copies.filter((row) => row.leadFill === id))
}

const firstOf = (copies: Copy[]): Copy | undefined =>
  copies.reduce<Copy | undefined>((first, row) => (first && Date.parse(first.at) <= Date.parse(row.at) ? first : row), undefined)

export function Feed({ copies }: { copies: Copy[] }) {
  // What was there when the page opened does not light up.
  const [before] = useState(() => new Set(copies.map((row) => row.leadFill)))
  return (
    <div role="log" aria-label="Live feed">
      <ol className="feed">
        {byFill(copies).map((fill) => {
          const id = fill[0]?.leadFill
          return <FeedItem key={id} fill={fill} isNew={id !== undefined && !before.has(id)} />
        })}
      </ol>
    </div>
  )
}

const leadSize = ({ leadUnits, leadLots }: Copy): string => (leadUnits === null ? '' : unitsText({ units: leadUnits, lots: leadLots }))

const leadPriceText = ({ isEntry, leadUnits, leadPrice }: Copy): string => {
  if (leadPrice !== null) return `at ${price(leadPrice)}`
  // For example the next try of one that was refused. The lead did nothing then.
  return !isEntry && leadUnits === null ? 'Exit made by TradinX' : 'Price of the lead not known'
}

function FeedItem({ fill, isNew }: { fill: Copy[]; isNew: boolean }) {
  const first = firstOf(fill)
  if (!first) return null
  return (
    <li className={isNew ? 'new' : undefined}>
      <div className="fill">
        <span className="num">{clock(first.at)}</span><b>{[sideText(first.side), leadSize(first)].filter(Boolean).join(' ')}</b><span>{first.name}</span>
        <span className="num">{leadPriceText(first)}</span>
      </div>
      <ul>{fill.map((copy) => <FeedCopy key={copy.id} copy={copy} />)}</ul>
    </li>
  )
}

function FeedCopy({ copy }: { copy: Copy }) {
  const { accounts } = useShared()
  const { tone, text } = copyTag(copy.state)
  const lots = copiedText(copy)
  const why = copyWhy(copy)
  // Lots stand for the state only where they say the same.
  const says = lots && (copy.state === 'copied' || copy.state === 'partlyCopied') ? lots : [text, lots].filter(Boolean).join(', ')
  return (
    <li>
      <span>{nameOf(accounts.value, copy.account).name}</span>
      <Tag tone={tone} text={says} />
      <span className="num">{[copyPrice(copy), copyDelay(copy)].filter(Boolean).join(', ')}</span>
      {why && <small>{why}</small>}
    </li>
  )
}
