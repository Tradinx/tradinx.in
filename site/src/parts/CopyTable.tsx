import type { ReactNode } from 'react'
import type { Copy } from '../api/types.ts'
import { subtract } from '../decimal.ts'
import { clock, copiedText, price, seconds, signedPrice } from '../format.ts'
import { copyTag, copyWhy, NOT_KNOWN, sideText } from '../words.ts'
import { AccountLabel, Tag } from './basics.tsx'

const COLUMNS = ['Time', 'Account', 'Order', 'Result', 'Price', 'From lead', 'Delay'] as const
const isNumber = (label: string): boolean => ['Price', 'From lead', 'Delay'].includes(label)

/** On a phone each copy is a block of its own. The roles are written out, because the styles for that take them away. */
export const CopyTable = ({ copies, name }: { copies: Copy[]; name: string }) => (
  <div className="scroll copies" role="region" aria-label={name} tabIndex={0}>
    <table role="table">
      <thead role="rowgroup">
        <tr role="row">{COLUMNS.map((label) => <th key={label} role="columnheader" className={isNumber(label) ? 'r' : undefined}>{label}</th>)}</tr>
      </thead>
      <tbody role="rowgroup">{copies.map((copy) => <CopyRow key={copy.id} copy={copy} />)}</tbody>
    </table>
  </div>
)

const Cell = ({ label, className, children }: { label: (typeof COLUMNS)[number]; className?: string; children: ReactNode }) => (
  <td role="cell" data-label={label} className={className}>{children}</td>
)

/** Only what has filled has these numbers. One that is missing then is not known. */
const ofFilled = <T,>(copy: Copy, value: T | null, show: (value: T) => string): string => {
  if (copy.filledUnits === 0) return ''
  return value === null ? NOT_KNOWN : show(value)
}

export const copyPrice = (copy: Copy): string => ofFilled(copy, copy.price, price)
export const copyDelay = (copy: Copy): string => ofFilled(copy, copy.delayMs, seconds)
const fromLead = (copy: Copy): string => {
  const { price: own, leadPrice } = copy
  return ofFilled(copy, own === null || leadPrice === null ? null : subtract(own, leadPrice), signedPrice)
}

function CopyRow({ copy }: { copy: Copy }) {
  const why = copyWhy(copy)
  return (
    <tr role="row">
      <Cell label="Time" className="num">{clock(copy.at)}</Cell>
      <Cell label="Account"><AccountLabel id={copy.account} /></Cell>
      <Cell label="Order">{sideText(copy.side)} {copiedText(copy)} <span className="nowrap">{copy.name}</span></Cell>
      <Cell label="Result"><Tag {...copyTag(copy.state)} />{why && <small className="why">{why}</small>}</Cell>
      <Cell label="Price" className="r num">{copyPrice(copy)}</Cell>
      <Cell label="From lead" className="r num">{fromLead(copy)}</Cell>
      <Cell label="Delay" className="r num">{copyDelay(copy)}</Cell>
    </tr>
  )
}
