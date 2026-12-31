/** What is on each step of a new setup, and of one that is changed. */

import type { ReactNode } from 'react'
import type { Account, Setup } from '../api/types.ts'
import {
  areRulesOk, commonRules, type Draft, type FollowerDraft, isCombineOk, isSizeOk, LONGEST_NAME, type Rules, whyNotFollower, whyNotLead, withFollower,
} from '../draft.ts'
import { lotsText, wholeRupees } from '../format.ts'
import { useShared } from '../shared.ts'
import { PRODUCTS, SEGMENTS } from '../words.ts'
import { AccountLabel, Tag } from './basics.tsx'
import { CombineFields, RuleFields, SizeFields, SizePreview } from './fields.tsx'

export type StepProps = {
  draft: Draft
  setDraft: (draft: Draft) => void
  accounts: Account[]
  setups: Pick<Setup, 'id' | 'name'>[]
  /** The setup that is changed. Null for a new one. */
  own: string | null
  /** Its followers as they were when the form began. */
  saved?: FollowerDraft[]
  /** Used when nobody has typed a name. */
  suggestedName: string
}

export const STEP_NAMES = ['Lead', 'Followers', 'Size', 'Limits', 'Review']

export function FeedTag({ account }: { account: Account }) {
  if (!account.isLoggedIn) return <Tag tone="bad" text="Login needed" />
  return account.canLead ? <Tag tone="ok" text="Live" /> : <Tag tone="mute" text="Follower only" />
}

/** Those that can be picked come first. */
const usableFirst = (accounts: Account[], why: (account: Account) => string | null): Account[] =>
  [...accounts].sort((a, b) => Number(why(a) !== null) - Number(why(b) !== null))

type ChoiceProps = { kind: 'radio' | 'checkbox'; account: Account; isChosen: boolean; why: string | null; note: string; children?: ReactNode; onChange: (isOn: boolean) => void }

const Choice = ({ kind, account, isChosen, why, note, children, onChange }: ChoiceProps) => (
  <label className="choice">
    <input type={kind} name={kind} checked={isChosen} disabled={why !== null && !isChosen} onChange={(event) => onChange(event.target.checked)} />
    <span><AccountLabel id={account.id} /><small className="why">{why ?? note}</small></span>
    {children}
  </label>
)

export function LeadStep({ draft, setDraft, accounts, setups, own }: StepProps) {
  const lead = accounts.find((row) => row.id === draft.lead)
  if (own !== null) {
    return (
      <>
        <p>To copy another account, make a new setup.</p>
        <ul className="accounts"><li><span>{draft.lead !== null && <AccountLabel id={draft.lead} />}</span>{lead && <FeedTag account={lead} />}</li></ul>
      </>
    )
  }
  const why = (account: Account) => whyNotLead(account, setups)
  const choose = (id: string) => setDraft({ ...draft, lead: id, followers: draft.followers.filter((row) => row.account !== id) })
  return (
    <>
      <p>Its fills are copied to the others. Only new orders are copied after you turn this on.</p>
      <div className="choices">
        {usableFirst(accounts, why).map((account) => (
          <Choice key={account.id} kind="radio" account={account} isChosen={draft.lead === account.id} why={why(account)}
            note={account.isPaper ? 'Practice trades, fills seen right away' : 'Fills seen right away'} onChange={() => choose(account.id)}>
            <FeedTag account={account} />
          </Choice>
        ))}
      </div>
    </>
  )
}

export function FollowersStep({ draft, setDraft, accounts, setups, own, saved }: StepProps) {
  const { me } = useShared()
  const why = (account: Account) => whyNotFollower(account, setups, own)
  const isIn = (id: string) => draft.followers.some((row) => row.account === id)
  return (
    <>
      <p>An account can be in one setup only, as lead or as follower.</p>
      {me.value?.paperOnly && <p className="notice"><span><b>Paper accounts only.</b> This copy of TradinX opens no positions in other accounts.</span></p>}
      <div className="choices">
        {usableFirst(accounts, why).filter((account) => account.id !== draft.lead).map((account) => (
          <Choice key={account.id} kind="checkbox" account={account} isChosen={isIn(account.id)} why={why(account)}
            note={account.isPaper ? 'No real money' : 'Ready'} onChange={(isOn) => setDraft(withFollower(draft, account.id, isOn, saved))} />
        ))}
      </div>
    </>
  )
}

export function SizeStep({ draft, setDraft }: StepProps) {
  const change = (next: FollowerDraft) => setDraft({ ...draft, followers: draft.followers.map((row) => (row.account === next.account ? next : row)) })
  return (
    <>
      <p>Sizes are whole lots, rounded down. Less than one lot is skipped.</p>
      {draft.followers.map((row) => <SizeRow key={row.account} follower={row} onChange={change} />)}
      <CombineFields value={draft.combineSecs} onChange={(combineSecs) => setDraft({ ...draft, combineSecs })} />
    </>
  )
}

function SizeRow({ follower, onChange }: { follower: FollowerDraft; onChange: (next: FollowerDraft) => void }) {
  const id = `size-${follower.account}`
  return (
    <div className="size-row" role="group" aria-labelledby={id}>
      <span id={id}><AccountLabel id={follower.account} /></span>
      <SizeFields value={follower.size} onChange={(size) => onChange({ ...follower, size })} />
      <SizePreview size={follower.size} />
    </div>
  )
}

export function LimitsStep({ draft, setDraft }: StepProps) {
  const common = commonRules(draft.followers)
  const setAll = (rules: Rules) => setDraft({ ...draft, rules, followers: draft.followers.map((row) => ({ ...row, rules })) })
  if (common) {
    return (
      <>
        <p>These apply to every follower. You can change one account later. Exits are always tried.</p>
        <RuleFields value={common} onChange={setAll} />
      </>
    )
  }
  return (
    <div className="notice">
      <div><b>The accounts have different limits.</b> They stay as they are. You can change one account on its own page.</div>
      <button type="button" className="btn" onClick={() => setAll(draft.rules)}>Set the same for all</button>
    </div>
  )
}

export function ReviewStep({ draft, setDraft, accounts, suggestedName }: StepProps) {
  const lead = accounts.find((row) => row.id === draft.lead)
  const common = commonRules(draft.followers)
  return (
    <>
      <div>
        <label htmlFor="setup-name">Name</label>
        <input type="text" id="setup-name" maxLength={LONGEST_NAME} value={draft.name ?? suggestedName} onChange={(event) => setDraft({ ...draft, name: event.target.value })} />
      </div>
      <dl className="review-list">
        <dt>Lead</dt><dd>{draft.lead !== null && <AccountLabel id={draft.lead} />} {lead && <FeedTag account={lead} />}</dd>
        <dt>Followers</dt>
        <dd>{draft.followers.map((row) => <div key={row.account}><AccountLabel id={row.account} />, {sizeWords(row)}</div>)}</dd>
        <dt>Copies</dt><dd>{common ? kindWords(common) : 'Different for each account'}</dd>
        <dt>Split orders</dt><dd>{combineWords(draft.combineSecs)}</dd>
        <dt>Limits</dt><dd>{common ? limitWords(common) : 'Different for each account'}</dd>
      </dl>
      <MoneyNotice draft={draft} accounts={accounts} />
      <p>What the lead already holds is not copied. Do not trade the same instrument by hand in a follower.</p>
    </>
  )
}

const sizeWords = ({ size }: FollowerDraft): string => (size.by === 'fixedLots' ? `${lotsText(size.amount)} each time` : `${size.amount}x the lead`)
const combineWords = (secs: string | null): string => (secs === null ? 'Each piece is copied on its own' : `Combined into one, after ${secs} seconds`)
const names = <T,>(all: [T, string][], chosen: T[]): string => all.filter(([item]) => chosen.includes(item)).map(([, text]) => text).join(', ')
const kindWords = (rules: Rules): string => `${names(SEGMENTS, rules.segments)}. ${names(PRODUCTS, rules.products)}.`
const limitWords = (rules: Rules): string =>
  [
    rules.maxLots && `${lotsText(rules.maxLots)} open`,
    rules.dailyLoss && `${wholeRupees(rules.dailyLoss)} daily loss`,
    rules.maxDelaySecs && `${rules.maxDelaySecs} seconds late`,
    rules.maxGapPct && `${rules.maxGapPct}% price move`,
  ].filter(Boolean).join(', ') || 'No limits'

export function MoneyNotice({ draft, accounts }: Pick<StepProps, 'draft' | 'accounts'>) {
  const isPaper = (id: string | null) => accounts.find((row) => row.id === id)?.isPaper === true
  if (draft.followers.every((row) => isPaper(row.account))) {
    return <p className="notice ok-note"><span><b>No real orders.</b> Every follower is a paper account.</span></p>
  }
  return (
    <p className="notice">
      <span><b>This places real orders.</b>{isPaper(draft.lead) && ' Your practice trades in the lead become real trades in the followers.'} Followers trade after the lead’s fill, so prices can differ slightly.</span>
    </p>
  )
}

/** Whether a step is filled in, in the order of the steps. */
export function isStepDone(step: number, { draft, accounts, setups, own }: Omit<StepProps, 'setDraft' | 'suggestedName'>): boolean {
  const find = (id: string | null) => accounts.find((row) => row.id === id)
  const lead = find(draft.lead)
  const canFollow = (id: string) => {
    const account = find(id)
    // One that is in this setup already can stay, also when Cirrus does not list it now.
    return account ? whyNotFollower(account, setups, own) === null : own !== null
  }
  const done = [
    () => own !== null || (lead !== undefined && whyNotLead(lead, setups) === null),
    () => draft.followers.length > 0 && draft.followers.every((row) => canFollow(row.account)),
    () => draft.followers.every((row) => isSizeOk(row.size)) && isCombineOk(draft.combineSecs),
    () => draft.followers.every((row) => areRulesOk(row.rules)),
    () => draft.name === null || draft.name.trim().length > 0,
  ]
  return done[step]?.() ?? false
}
