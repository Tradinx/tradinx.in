import { act, screen, waitFor } from '@testing-library/react'
import type { UserEvent } from '@testing-library/user-event'
import { expect, test } from 'vitest'
import { emptyDraft, START_SIZE, STARTING_LIMITS, startingRules } from '../draft.ts'
import { readDraft, writeDraft } from '../stored.ts'
import { goBack, openPage, press } from '../testing/page.tsx'
import { asked } from '../testing/world.ts'

const choose = async (user: UserEvent, role: 'radio' | 'checkbox', name: RegExp) => user.click(await screen.findByRole(role, { name }))
const isDisabled = async (name: string) => (await screen.findByRole<HTMLButtonElement>('button', { name })).disabled

/** To the step with the sizes. */
async function toSizes(user: UserEvent) {
  await choose(user, 'radio', /Kotak Neo 3315/)
  await press(user, 'Continue')
  await choose(user, 'checkbox', /Dhan 5560/)
  await choose(user, 'checkbox', /practice 4/)
  await press(user, 'Continue')
}

test('from the lead to a setup that is turning on', async () => {
  const { world, user } = openPage('/new-setup')
  await screen.findByRole('heading', { name: 'Which account do you trade in?' })
  expect(await isDisabled('Continue')).toBe(true)
  await toSizes(user)
  const [first] = screen.getAllByRole('textbox', { name: 'Times the lead' })
  await user.clear(first!)
  expect(await isDisabled('Continue')).toBe(true)
  await user.type(first!, '0.5')
  screen.getByText((_, element) => element?.tagName === 'P' && element.textContent === 'Lead buys 2 lots, this account buys 1 lot')
  await press(user, 'Continue')
  await screen.findByRole('heading', { name: 'When should copying hold back?' })
  await press(user, 'Continue')
  await screen.findByText('This places real orders.')
  const name = screen.getByRole('textbox', { name: 'Name' })
  await user.clear(name)
  await user.type(name, 'Morning')
  await user.dblClick(await screen.findByRole('button', { name: 'Turn on copying' }))
  await screen.findByRole('heading', { level: 1, name: 'Morning' })
  expect(asked(world, 'POST')).toEqual(['POST /setups', 'POST /setups/s3/on'])
  expect(world.requests.find((row) => row.path === '/setups/s3/on')?.body).toEqual({ leaveOpen: false })
  expect(world.requests.find((row) => row.path === '/setups' && row.method === 'POST')?.body).toMatchObject({
    name: 'Morning', lead: 'kotak', combineMs: null,
    followers: [
      { account: 'dhan2', size: { multiplier: '0.5' }, maxLots: null, dailyLoss: null, maxDelaySecs: null, maxGapPct: null },
      { account: 'paper4', size: { multiplier: '1' }, segments: ['options', 'futures'], products: ['intraday', 'carryForward'] },
    ],
  })
}, 15_000)

test('accounts that cannot be picked say why', async () => {
  openPage('/new-setup')
  const angel = await screen.findByRole<HTMLInputElement>('radio', { name: /Angel One 6402/ })
  expect(angel.disabled).toBe(true)
  expect(angel.closest('label')?.textContent).toContain('Log in at the broker first')
  expect((await screen.findByRole('radio', { name: /Zerodha 4821/ })).closest('label')?.textContent).toContain('Already in Index options')
})

test('back and a reload keep what was chosen', async () => {
  const { user } = openPage('/new-setup')
  await toSizes(user)
  await screen.findByRole('heading', { name: 'How much should each account trade?' })
  await goBack()
  await screen.findByRole('heading', { name: 'Which accounts should copy it?' })
  expect((await screen.findByRole<HTMLInputElement>('checkbox', { name: /Dhan 5560/ })).checked).toBe(true)
  expect(sessionStorage.length).toBe(1)
})

test('a step in the address that is not reached yet does not open', async () => {
  openPage('/new-setup?step=5')
  await screen.findByRole('heading', { name: 'Which account do you trade in?' })
})

test('only paper followers: no real orders', async () => {
  const { user } = openPage('/new-setup')
  await choose(user, 'radio', /Kotak Neo 3315/)
  await press(user, 'Continue')
  await choose(user, 'checkbox', /practice 4/)
  for (const _ of [1, 2, 3]) await press(user, 'Continue')
  await screen.findByText('No real orders.')
})

test('a refusal is shown and nothing is lost', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  for (const _ of [1, 2]) await press(user, 'Continue')
  await screen.findByRole('button', { name: 'Turn on copying' })
  const handle = world.handle.bind(world)
  world.handle = async (request) => (request.method === 'POST'
    ? { status: 400, body: { error: { reason: 'badSetup', text: 'A setup can have at most 20 followers.' } } } : handle(request))
  await press(user, 'Turn on copying')
  await screen.findByText('A setup can have at most 20 followers.')
  screen.getByRole('heading', { name: 'Check and turn on' })
})

test('a setup that was made but not turned on says so', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  for (const _ of [1, 2]) await press(user, 'Continue')
  const handle = world.handle.bind(world)
  world.handle = async (request) => (request.path.endsWith('/on')
    ? { status: 503, body: { error: { reason: 'notReady', text: 'Try again in a minute.' } } } : handle(request))
  await press(user, 'Turn on copying')
  await screen.findByText('The setup is saved, but it is not turned on.')
  await waitFor(() => expect(screen.getAllByText('Try again in a minute.').length).toBeGreaterThan(0))
})

test('without accounts it says what is needed', async () => {
  openPage('/new-setup', 'empty')
  await screen.findByRole('heading', { name: 'You need two accounts' })
})

test('a double click on Continue does not turn on copying unseen', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  await press(user, 'Continue')
  await screen.findByRole('heading', { name: 'When should copying hold back?' })
  await user.dblClick(await screen.findByRole('button', { name: 'Continue' }))
  await screen.findByRole('heading', { name: 'Check and turn on' })
  await act(() => new Promise((done) => setTimeout(done, 50)))
  expect(asked(world, 'POST')).toEqual([])
})

test('wrong limits do not go on', async () => {
  const { user } = openPage('/new-setup')
  await toSizes(user)
  await press(user, 'Continue')
  const loss = await screen.findByRole('textbox', { name: /Daily loss stop/ })
  await user.clear(loss)
  await user.type(loss, '0')
  await screen.findByText('A number above 0, or empty')
  expect(await isDisabled('Continue')).toBe(true)
})

test('a setup can go without any limit', async () => {
  const { user } = openPage('/new-setup')
  await toSizes(user)
  await press(user, 'Continue')
  await screen.findByText('All limits are optional.')
  const fields = screen.getAllByRole<HTMLInputElement>('textbox', { name: /optional/ })
  expect(fields.map((field) => field.value)).toEqual(['', '', '', ''])
  await press(user, 'Continue')
  await screen.findByText('No limits')
})

test('split orders can be combined, with a time that is recommended', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  expect(screen.queryByRole('textbox', { name: /Wait for more pieces/ })).toBeNull()
  await choose(user, 'checkbox', /Combine split orders into one/)
  const time = screen.getByRole<HTMLInputElement>('textbox', { name: /Wait for more pieces/ })
  expect(time.value).toBe('0.5')
  await user.clear(time)
  expect(await isDisabled('Continue')).toBe(true)
  await user.type(time, '9')
  await screen.findByText('0.1 to 5 seconds')
  await user.clear(time)
  await user.type(time, '1.2')
  for (const _ of [1, 2]) await press(user, 'Continue')
  await screen.findByText('Combined into one, after 1.2 seconds')
  await press(user, 'Turn on copying')
  await screen.findByText('Split orders are combined into one, after 1.2 seconds.')
  expect(world.requests.find((row) => row.path === '/setups' && row.method === 'POST')?.body).toMatchObject({ combineMs: 1200 })
}, 15_000)

test('practice trades that become real ones are named', async () => {
  const { user } = openPage('/new-setup')
  await choose(user, 'radio', /practice 4/)
  await press(user, 'Continue')
  await choose(user, 'checkbox', /Dhan 5560/)
  for (const _ of [1, 2, 3]) await press(user, 'Continue')
  await screen.findByText('This places real orders.')
  screen.getByText(/Your practice trades in the lead become real trades/)
})

test('an account that is gone does not hold up a draft that was kept', async () => {
  const { user } = openPage('/new-setup', 'normal', () => writeDraft({
    ...emptyDraft(STARTING_LIMITS), lead: 'kotak', followers: ['gone', 'dhan2'].map((account) => ({ account, size: START_SIZE, rules: startingRules(STARTING_LIMITS) })),
  }))
  await press(user, 'Continue')
  await screen.findByRole('heading', { name: 'Which accounts should copy it?' })
  expect(await isDisabled('Continue')).toBe(false)
})

test('when the answer to a new setup is lost, the page finds it and does not make a second one', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  for (const _ of [1, 2]) await press(user, 'Continue')
  const handle = world.handle.bind(world)
  world.handle = async (request) => {
    const reply = await handle(request)
    if (request.method === 'POST') throw new TypeError('Failed to fetch')
    return reply
  }
  await press(user, 'Turn on copying')
  await screen.findByText('The setup is saved, but it is not turned on.')
  expect(window.location.pathname).toBe('/setups/s3')
  expect(asked(world, 'POST')).toEqual(['POST /setups'])
  expect(readDraft().lead).toBeNull()
})

test('when a new setup did not arrive, nothing is lost and it can be tried again', async () => {
  const { world, user } = openPage('/new-setup')
  await toSizes(user)
  for (const _ of [1, 2]) await press(user, 'Continue')
  const handle = world.handle.bind(world)
  world.handle = async (request) => {
    if (request.method === 'POST') throw new TypeError('Failed to fetch')
    return handle(request)
  }
  await press(user, 'Turn on copying')
  await screen.findByText(/TradinX did not answer. It may have been done all the same/)
  expect((await screen.findByRole<HTMLButtonElement>('button', { name: 'Turn on copying' })).disabled).toBe(false)
  expect(readDraft().lead).toBe('kotak')
})
