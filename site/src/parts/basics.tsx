import type { ReactNode } from 'react'
import { isNegative } from '../decimal.ts'
import { asOf, rupees } from '../format.ts'
import { Link, PATHS } from '../route.tsx'
import { nameOf, useShared } from '../shared.ts'
import { NOT_KNOWN, type TagWords } from '../words.ts'

/** The icon is an X: one lead arm comes in, three copies go out. */
const Logo = () => (
  <svg className="logo" viewBox="0 0 64 64" aria-hidden="true">
    <rect width="64" height="64" rx="15" />
    <g transform="translate(8.32 8.32) scale(.74)">
      <path d="M13 13L51 51M32 32L51 13" />
      <path className="lead-arm" d="M13 51L20.5 43.5" />
    </g>
  </svg>
)

export const Brand = ({ to }: { to: string }) => <Link className="brand" to={to}><Logo /><span>TradinX</span></Link>

export const Tag = ({ tone, text }: TagWords) => <span className={`tag ${tone}`}>{text}</span>

export const Stat = ({ label, note, children }: { label: string; note?: string | undefined; children: ReactNode }) => (
  <div><dt>{label}</dt><dd>{children}</dd>{note && <small>{note}</small>}</div>
)

/** A result, or that it is not known. Never 0 in its place. */
export function Pnl({ amount }: { amount: string | null | undefined }) {
  if (amount === null || amount === undefined) return NOT_KNOWN
  const text = rupees(amount)
  if (text === '₹0') return <span className="num">{text}</span>
  return <span className={`num ${isNegative(amount) ? 'loss' : 'gain'}`}>{text}</span>
}

/** Prices and results come from Cirrus, as it last sent them. */
export const PricesAt = ({ at }: { at: string | null }) => (
  <small>{at === null ? 'No prices from Cirrus yet' : `Prices from Cirrus, as of ${asOf(at, Date.now())}`}</small>
)

export function AccountLabel({ id }: { id: string }) {
  const { name, tail } = nameOf(useShared().accounts.value, id)
  return <><b>{name}</b> <small>{tail}</small></>
}

type BlankProps = { title: string; children: ReactNode; button?: ReactNode; isPage?: boolean }

export function Blank({ title, children, button, isPage }: BlankProps) {
  const Title = isPage ? 'h1' : 'h2'
  return <div className="blank"><Title>{title}</Title><p>{children}</p>{button}</div>
}

export const Loading = () => (
  <div className="loading" aria-busy="true">
    <p className="sr" role="status">Loading</p>
    {[1, 2, 3, 4, 5, 6].map((row) => <i key={row} />)}
  </div>
)

export const NotThere = ({ what }: { what: string }) => (
  <Blank isPage title={`${what} is not there`} button={<Link className="btn solid" to={PATHS.overview}>Go to Overview</Link>}>
    It may have been deleted, or the address is wrong.
  </Blank>
)
