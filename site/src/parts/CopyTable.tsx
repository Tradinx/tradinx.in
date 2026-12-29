import type { Copy } from '../api/types.ts'
import { subtract } from '../decimal.ts'
import { clock, copiedText, price, seconds, signedPrice } from '../format.ts'
import { copyTag, copyWhy, NOT_KNOWN, sideText } from '../words.ts'
import { AccountLabel, Tag } from './basics.tsx'

export const CopyTable = ({ copies, name }: { copies: Copy[]; name: string }) => (
  <div className="scroll" role="region" aria-label={name} tabIndex={0}>
    <table>
      <thead>
        <tr><th>Time</th><th>Account</th><th>Order</th><th>Result</th><th className="r">Price</th><th className="r">From lead</th><th className="r">Delay</th></tr>
      </thead>
      <tbody>{copies.map((copy) => <CopyRow key={copy.id} copy={copy} />)}</tbody>
    </table>
  </div>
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
    <tr>
      <td className="num">{clock(copy.at)}</td>
      <td><AccountLabel id={copy.account} /></td>
      <td>{sideText(copy.side)} {copiedText(copy)} <span className="nowrap">{copy.name}</span></td>
      <td><Tag {...copyTag(copy.state)} />{why && <small className="why">{why}</small>}</td>
      <td className="r num">{copyPrice(copy)}</td>
      <td className="r num">{fromLead(copy)}</td>
      <td className="r num">{copyDelay(copy)}</td>
    </tr>
  )
}
