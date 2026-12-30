import { act, screen, waitFor, within } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import type { World } from '../../fake/world.ts'
import { dialog, noDialog, openPage, press } from '../testing/page.tsx'
import { asked } from '../testing/world.ts'

const statOf = async (name: string) => (await screen.findByText(name, { selector: 'dt' })).parentElement?.textContent

test('it shows the day, the setups and the latest copies', async () => {
  openPage('/overview')
  expect(await statOf('Net P&L, followers')).toContain('+₹17,449')
  expect(await statOf('Orders copied')).toContain('18')
  expect(await statOf('Not copied')).toContain('2')
  expect(await statOf('Slowest copy')).toContain('0.9s')
  expect(screen.getByText('Prices from Cirrus, as of 12:52:10')).toBeTruthy()
  expect(screen.getByText(/Zerodha 4821 to Dhan 1190, Upstox 7734, Fyers 0258, Paper account practice 1/)).toBeTruthy()
  const rows = within(screen.getByRole('table')).getAllByRole('row')
  expect(rows).toHaveLength(5)
  expect(rows[3]?.textContent).toContain('Broker said: not enough margin')
})

test('it is loading until the first answer', () => {
  openPage('/overview')
  expect(screen.getByText('Loading')).toBeTruthy()
})

test('nothing yet: it says what is needed', async () => {
  openPage('/overview', 'empty')
  await screen.findByRole('heading', { name: 'Nothing is copied yet' })
  expect(screen.getByRole('link', { name: 'Make a setup' }).getAttribute('href')).toBe('/new-setup')
})

test('without any answer it can be tried again', async () => {
  const { world, user } = openPage('/overview', 'error')
  await screen.findByRole('heading', { name: 'This page could not load' })
  world.set({ isAway: false })
  await press(user, 'Try again')
  await screen.findByRole('heading', { name: 'Your setups' })
})

test('not_known_is_never_zero', async () => {
  openPage('/overview', 'problems')
  expect(await statOf('Net P&L, followers')).toBe('Net P&L, followersNot knownNot known in 1 of your accounts')
  expect(await statOf('Not copied')).toContain('1 not known')
})

test('the values stay with their age when the API is away', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  const { world } = openPage('/overview')
  await screen.findByRole('heading', { name: 'Your setups' })
  world.set({ isAway: true })
  await act(() => vi.advanceTimersByTimeAsync(6000))
  await screen.findByText('TradinX does not answer.')
  await screen.findByText(/seconds ago/)
  expect(await statOf('Net P&L, followers')).toContain('+₹17,449')
})

test('alerts come in the order of the API, with its words and its buttons', async () => {
  openPage('/overview', 'problems', (world) => world.set({
    alerts: [{ ...world.state.alerts[0]!, kind: 'somethingNew', title: 'Something new', text: 'Only the server knows it.', can: ['done'] }],
  }))
  const alerts = within(await screen.findByRole('region', { name: 'Alerts' }))
  alerts.getByRole('heading', { name: 'Something new' })
  alerts.getByText('Only the server knows it.')
  expect(alerts.getAllByRole('button').map((row) => row.textContent)).toEqual(['Mark as done'])
})

test('when only the alerts do not load, it says so', async () => {
  openPage('/overview', 'normal', (world) => {
    const handle = world.handle.bind(world)
    world.handle = async (request) => (request.path === '/alerts' ? { status: 503, body: null } : handle(request))
  })
  await screen.findByText('The alerts could not be loaded.')
  await screen.findByRole('heading', { name: 'Your setups' })
})

test('the time of the prices comes with the setups, and nothing more is asked', async () => {
  const { world } = openPage('/overview')
  await screen.findByText('Prices from Cirrus, as of 12:52:10')
  expect(asked(world, 'GET').filter((row) => row.startsWith('GET /setups/'))).toEqual([])
})

test('the page for broker accounts is the one that the API names', async () => {
  openPage('/overview')
  const link = await screen.findByRole('link', { name: /Log in to Angel One/ })
  expect(link.getAttribute('href')).toBe('https://cirrus.example/brokers')
})

test('pause and resume', async () => {
  const { world, user } = openPage('/overview')
  await press(user, 'Pause Index options')
  await press(user, 'Resume Index options')
  await screen.findByRole('button', { name: 'Pause Index options' })
  expect(asked(world, 'POST')).toEqual(['POST /setups/main/pause', 'POST /setups/main/resume'])
})

test('what_is_open_is_asked_first_and_named, before turning on', async () => {
  const { world, user } = openPage('/overview')
  await press(user, 'Turn on Practice run')
  const question = await dialog('Copied trades are still open')
  question.getByText(/NIFTY 29 Dec 26000 PE in Paper account practice 3/)
  expect(asked(world, 'POST')).toEqual([])
  await user.click(question.getByRole('button', { name: 'Turn on anyway' }))
  await waitFor(() => expect(asked(world, 'POST')).toEqual(['POST /setups/practice/on']))
  expect(world.requests.find((row) => row.method === 'POST')?.body).toEqual({ leaveOpen: false })
  expect(asked(world, 'POST')).toHaveLength(1)
})

const turnOnPractice = async (prepare: (world: World) => void = () => undefined) => {
  const opened = openPage('/overview', 'normal', (world) => { world.settings = { ...world.settings, workMs: 0 } })
  await press(opened.user, 'Turn on Practice run')
  const question = await dialog('Copied trades are still open')
  prepare(opened.world)
  await opened.user.click(question.getByRole('button', { name: 'Turn on anyway' }))
  return opened
}
const posted = (world: World) => world.requests.filter((row) => row.method === 'POST').map((row) => row.body)

test('turning on: when the service names what was agreed to, it goes on without another question', async () => {
  const { world } = await turnOnPractice()
  await waitFor(() => expect(posted(world)).toEqual([{ leaveOpen: false }, { leaveOpen: true }]))
  await waitFor(() => expect(world.state.setups[1]?.state).toBe('on'))
})

test('turning on: when the service names something else, the user decides again', async () => {
  const { world, user } = await turnOnPractice((one) => one.set({
    setups: one.state.setups.map((row) => (row.id === 'practice' ? { ...row, followers: row.followers.map((each) => ({ ...each, open: [{ ...each.open![0]!, units: 130, lots: '2' }] })) } : row)),
  }))
  await screen.findByText('It was not turned on.')
  expect(posted(world)).toEqual([{ leaveOpen: false }])
  await press(user, 'Turn on anyway')
  const question = await dialog('Copied trades are still open')
  question.getByText('2 lots')
  await user.click(question.getByRole('button', { name: 'Turn on anyway' }))
  await waitFor(() => expect(posted(world)).toEqual([{ leaveOpen: false }, { leaveOpen: true }]))
})

test('a setup that is on or paused has no delete', async () => {
  openPage('/overview', 'normal', (world) => world.set({ setups: [{ ...world.state.setups[0]!, state: 'paused' }, ...world.state.setups.map((row) => ({ ...row, id: `${row.id}2`, state: 'on' as const }))] }))
  await screen.findByRole('heading', { name: 'Your setups' })
  expect(screen.queryByRole('button', { name: /Delete/ })).toBeNull()
})

const failing = (path: string) => (world: World) => {
  const handle = world.handle.bind(world)
  world.handle = async (request) => (request.path === path ? { status: 503, body: { error: { reason: 'notReady', text: 'Not ready.' } } } : handle(request))
}

test('when only the copies do not load, the setups and their buttons stay', async () => {
  openPage('/overview', 'normal', failing('/copies'))
  await screen.findByRole('button', { name: 'Pause Index options' })
  expect(await statOf('Orders copied')).toContain('Not known')
  expect(await statOf('Not copied')).toContain('Not known')
  screen.getByText(/The copies could not be loaded/)
  expect(await statOf('Net P&L, followers')).toContain('+₹17,449')
})

test.each(['/overview', '/setups/main'])('when nobody says whether TradinX copies, %s says so', async (path) => {
  openPage(path, 'normal', failing('/me'))
  await screen.findByText('Nobody knows whether TradinX is copying now.')
})

test.each(['/overview', '/setups/main'])('when that was known before, %s names it as old', async (path) => {
  const { world } = openPage(path)
  await screen.findByText(/Prices from Cirrus/)
  failing('/me')(world)
  await screen.findByText(/This page shows what was known at/, {}, { timeout: 7000 })
}, 10_000)

test('alerts that get no answer are named as old', async () => {
  const { world } = openPage('/overview')
  await screen.findByRole('region', { name: 'Alerts' })
  failing('/alerts')(world)
  await screen.findByText(/This page shows what was known at/, {}, { timeout: 7000 })
}, 10_000)

test('the note about a loss that is not kept stays, also after the last setup', async () => {
  const { user } = openPage('/overview', 'normal', (world) => world.set({ setups: world.state.setups.slice(1), copies: [] }))
  await press(user, 'Delete Practice run')
  await user.click((await dialog('Delete this setup?')).getByRole('button', { name: 'Delete' }))
  await screen.findByText('You have no setup.', {}, { timeout: 4000 })
  screen.getByText(/What Paper account practice 3 has lost today does not count/)
})

test('what_is_open_is_asked_first_and_named, before deleting', async () => {
  const { world, user } = openPage('/overview')
  await press(user, 'Delete Practice run')
  const question = await dialog('Delete this setup?')
  question.getByText(/NIFTY 29 Dec 26000 PE in Paper account practice 3/)
  await user.click(question.getByRole('button', { name: 'Delete' }))
  await waitFor(() => expect(world.state.setups).toHaveLength(1))
  await screen.findByText(/What Paper account practice 3 has lost today does not count/)
  expect(noDialog()).toBe(true)
})

test('a setup that cannot be read hides nothing else and does not look closed', async () => {
  openPage('/overview', 'normal', (world) => world.set({
    setups: [{ ...world.state.setups[0]!, id: 'broken', name: 'broken', state: 'unreadable', lead: null, followers: [] }, ...world.state.setups],
  }))
  await screen.findByText('Cannot be read')
  await screen.findByText(/What is open in it is not known/)
  await screen.findByRole('link', { name: 'Open Index options' })
  expect(await statOf('Net P&L, followers')).toContain('Not known')
})

test('more than one page of copies: the numbers say what they are about', async () => {
  openPage('/overview', 'normal', (world) => world.set({
    copies: Array.from({ length: 130 }, (_, i) => ({ ...world.state.copies[3]!, id: `c${i}` })),
  }))
  expect(await statOf('Orders copied')).toContain('100+')
})

test('without the orders of the lead a setup is not shown as on', async () => {
  openPage('/overview', 'feed')
  const card = within((await screen.findByRole('heading', { level: 3, name: 'Index options' })).closest('article')!)
  card.getByText('Not copying')
  expect(card.queryByText('On')).toBeNull()
  card.getByText(/The orders of Zerodha 4821 do not reach TradinX now/)
  const off = within(screen.getByRole('heading', { level: 3, name: 'Practice run' }).closest('article')!)
  off.getByText('Off')
  expect(off.queryByText(/do not reach TradinX/)).toBeNull()
})

test('a follower that is not logged in at its broker is named', async () => {
  openPage('/overview', 'normal', (world) => world.set({ setups: world.state.setups.map((row) => ({ ...row, notLoggedIn: row.id === 'main' ? ['dhan', 'fyers'] : [] })) }))
  const named = await screen.findByText('Broker login needed in Dhan 1190 and Fyers 0258.')
  expect(named.parentElement?.textContent).toContain('Until then nothing is copied there, exits included')
})

test.each(['/overview', '/setups/main'])('a loss that did not count after turning on is said on %s', async (path) => {
  openPage(path, 'normal', (world) => world.set({ setups: world.state.setups.map((row) => ({ ...row, lossNotKept: row.id === 'main' ? ['dhan'] : [] })) }))
  await screen.findByText(/What Dhan 1190 has lost today does not count/)
})

test('after the last setup is deleted the result is not known, and not 0', async () => {
  openPage('/overview', 'normal', (world) => world.set({ setups: [] }))
  expect(await statOf('Net P&L, followers')).toBe('Net P&L, followersNot known')
})
