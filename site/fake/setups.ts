/** What the made-up API does with setups and their followers. */

import type { ApiError, Follower, FollowerInput, OpenUnits, Setup, SetupDetail, SetupChange, SetupInput } from '../src/api/types.ts'
import { follower } from './data.ts'
import type { State } from './scenes.ts'
import { answer, type Context, holdsCopied, refuse, type Result, turnedOff } from './world.ts'

const openOf = (setup: Setup): OpenUnits[] => setup.followers.flatMap((row) => row.open ?? [])
const isKnown = (setup: Setup): boolean => setup.followers.every((row) => row.open !== null)
const holdsAny = (setup: Setup): boolean => !isKnown(setup) || openOf(setup).length > 0

export function setupAnswer({ leadPnl: _pnl, leadOpen: _open, copies: _copies, ...setup }: SetupDetail): Setup {
  return setup
}

const change = (state: State, id: string, edit: (setup: SetupDetail) => SetupDetail): Partial<State> => ({
  setups: state.setups.map((row) => (row.id === id ? edit(row) : row)),
})

function changed(context: Context, id: string, edit: (setup: SetupDetail) => SetupDetail, status = 200): Result {
  const next = change(context.state, id, edit)
  const setup = next.setups?.find((row) => row.id === id)
  return { answer: answer(status, setup && setupAnswer(setup)), change: next }
}

/** Every account says in which setup it is. */
const withUse = (state: State, setups: SetupDetail[]): Partial<State> => ({
  setups,
  accounts: state.accounts.map((row) => ({
    ...row, inSetup: setups.find((one) => one.lead === row.id || one.followers.some((each) => each.account === row.id))?.id ?? null,
  })),
})

const newFollower = (input: FollowerInput): Follower => ({ ...follower(input.account, input.size, null, []), ...input })

const newSetup = (id: string, input: SetupInput): SetupDetail => ({
  id, name: input.name, state: 'off', lead: input.lead, followers: input.followers.map(newFollower), combineMs: input.combineMs, start: null, notLoggedIn: [], version: '1',
  leadPnl: null, leadOpen: null, feed: 'away', pricesAt: null, lossNotKept: [], copies: [],
})

export function saveSetup({ state }: Context, id: string | null, body: unknown): Result {
  const input = body as SetupInput
  if (!input.name || input.name.length > 40) return refuse(400, 'badSetup', 'The name must have 1 to 40 characters.', { field: 'name' })
  const ids = [input.lead, ...input.followers.map((row) => row.account)]
  const isUsed = state.accounts.some((row) => ids.includes(row.id) && row.inSetup !== null && row.inSetup !== id)
  if (isUsed) return refuse(409, 'badSetup', 'One of these accounts is in another setup already.')
  if (id === null) {
    const setup = newSetup(`s${state.setups.length + 1}`, input)
    return { answer: answer(201, setupAnswer(setup)), change: withUse(state, [...state.setups, setup]) }
  }
  const old = state.setups.find((row) => row.id === id)
  if (!old) return refuse(404, 'notFound', 'There is no such setup.')
  if (old.lead !== input.lead) return refuse(409, 'otherLead', 'The lead of a setup cannot change.')
  if ((body as SetupChange).version !== old.version) return refuse(409, 'changed', 'This setup was changed meanwhile.')
  const lost = openOf(old).filter((row) => !ids.includes(row.account))
  if (lost.length > 0) return holdsCopied(lost)
  const followers = input.followers.map((row) => ({ ...(old.followers.find((one) => one.account === row.account) ?? newFollower(row)), ...row }))
  const next = { ...old, name: input.name, followers, combineMs: input.combineMs, version: String(Number(old.version) + 1) }
  return { answer: answer(200, setupAnswer(next)), change: withUse(state, state.setups.map((row) => (row.id === id ? next : row))) }
}

export function deleteSetup({ state }: Context, id: string, body: unknown): Result {
  const setup = state.setups.find((row) => row.id === id)
  if (!setup) return refuse(404, 'notFound', 'There is no such setup.')
  if (setup.state !== 'off') return refuse(409, 'notOff', 'Turn the setup off first.')
  const open = openOf(setup)
  if (holdsAny(setup) && !leavesOpen(body)) return holdsCopied(open)
  const lossNotKept = [...new Set(open.map((row) => row.account))]
  return { answer: answer(200, { lossNotKept }), change: withUse(state, state.setups.filter((row) => row.id !== id)) }
}

const leavesOpen = (body: unknown): boolean => (body as { leaveOpen?: boolean } | null)?.leaveOpen === true

const setFollower = (id: string, edit: Partial<Follower>) => (setup: SetupDetail): SetupDetail => ({
  ...setup, followers: setup.followers.map((row) => (row.account === id ? { ...row, ...edit } : row)),
})

export function onSetup(context: Context, id: string, act: string, body: unknown, account?: string): Result {
  const setup = context.state.setups.find((row) => row.id === id)
  if (!setup) return refuse(404, 'notFound', 'There is no such setup.')
  if (account !== undefined) return onFollower(context, setup, act, account, body)
  switch (act) {
    case 'on': return turnOn(context, setup, body)
    case 'off': {
      const open = openOf(setup)
      if (holdsAny(setup) && !leavesOpen(body)) return holdsCopied(open)
      const result = changed(context, id, (row) => ({ ...row, state: 'off', start: null, feed: 'away', lossNotKept: [] }))
      return { ...result, answer: answer(200, turnedOff(isKnown(setup) ? open : null, context.settings)) }
    }
    case 'pause': return changed(context, id, (row) => ({ ...row, state: 'paused' }))
    case 'resume': return changed(context, id, (row) => ({ ...row, state: 'on' }))
    default: return refuse(404, 'notFound', 'There is no such thing.')
  }
}

function turnOn(context: Context, setup: SetupDetail, body: unknown): Result {
  if (setup.state !== 'off') return refuse(409, 'alreadyOn', 'This setup is on already.')
  if (setup.start?.state === 'underWay') return { answer: answer(202, {}) }
  const { workMs } = context.settings
  // As the service does it: the answer is that it has begun, and a refusal comes with the setup.
  const held: ApiError | null = holdsAny(setup) && !leavesOpen(body)
    ? { reason: 'holdsCopied', text: 'Copied units are still open.', units: openOf(setup) } : null
  const startError = held ?? context.settings.startError
  context.later(workMs, (state) => change(state, setup.id, (row) => (startError
    ? { ...row, start: { state: 'failed', error: startError } }
    : { ...row, state: 'on', start: null, feed: 'connected', followers: row.followers.map((one) => ({ ...one, open: [] })) })))
  return { answer: answer(202, {}), change: change(context.state, setup.id, (row) => ({ ...row, start: { state: 'underWay' } })) }
}

function onFollower(context: Context, setup: SetupDetail, act: string, account: string, body: unknown): Result {
  const { id } = setup
  const own = { ...setup, followers: setup.followers.filter((row) => row.account === account) }
  const isHeld = holdsAny(own) && !leavesOpen(body)
  switch (act) {
    case 'pause': return changed(context, id, setFollower(account, { state: 'paused' }))
    case 'resume':
      if (isHeld && own.followers[0]?.state === 'stopped') return holdsCopied(openOf(own))
      return changed(context, id, setFollower(account, { state: 'on' }))
    case 'stop': return isHeld ? holdsCopied(openOf(own)) : changed(context, id, setFollower(account, { state: 'stopped' }))
    case 'exit': {
      const refusal = context.misfit((body as { numbersSeen: string | null }).numbersSeen)
      if (refusal) return refusal
      context.later(context.settings.workMs, (state) => change(state, id, setFollower(account, { open: [], state: 'stopped' })))
      return { ...changed(context, id, setFollower(account, { state: 'leaving' })), answer: answer(202, { inDoubt: 0, isWaiting: false }) }
    }
    default: return refuse(404, 'notFound', 'There is no such thing.')
  }
}
