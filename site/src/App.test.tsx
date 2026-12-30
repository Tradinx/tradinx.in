import { act, screen, waitFor } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import { goBack, openPage, press } from './testing/page.tsx'
import type { World } from '../fake/world.ts'
import { ACCOUNTS_MS, ALWAYS_MS } from './pace.ts'
import { asked, hidePage } from './testing/world.ts'

test('home leads to the login with Cirrus and says what TradinX does', async () => {
  const { world } = openPage('/', 'normal', (made) => made.set({ isLoggedIn: false }))
  expect(screen.getByRole('heading', { level: 1, name: 'Trade in one account. Copy it to the rest.' })).toBeTruthy()
  for (const link of screen.getAllByRole('link', { name: 'Login with Cirrus' })) {
    expect(link.getAttribute('href')).toBe('/auth/start?next=%2Foverview')
  }
  await waitFor(() => expect(asked(world, 'GET')).toEqual(['GET /me']))
  expect(window.location.pathname).toBe('/')
})

test('home leads whoever is logged in to their own pages, and back does not return to it', async () => {
  const steps = window.history.length
  openPage('/')
  await screen.findByRole('heading', { level: 1, name: 'Overview' })
  expect(window.location.pathname).toBe('/overview')
  expect(window.history.length).toBe(steps)
})

test('without an answer home stays', async () => {
  const { world } = openPage('/', 'normal', (made) => made.set({ isAway: true }))
  await act(() => new Promise((done) => setTimeout(done, 50)))
  expect(window.location.pathname).toBe('/')
  expect(world.requests).toEqual([])
})

test('home says how a login has ended', () => {
  const { world } = openPage('/?login=refused')
  expect(screen.getByRole('alert').textContent).toContain('You did not allow TradinX to use Cirrus')
  expect(world.requests).toEqual([])
})

test('a_401_leads_to_the_login_and_back', async () => {
  openPage('/setups/main?x=1', 'normal', (world) => world.set({ isLoggedIn: false }))
  const link = await screen.findByRole('link', { name: 'Login with Cirrus' })
  expect(link.getAttribute('href')).toBe(`/auth/start?next=${encodeURIComponent('/setups/main?x=1')}`)
  expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull()
  // Cirrus can have ended it, and then nobody exits what is open.
  screen.getByText(/Then all setups are off, exits included/)
  expect(screen.queryByText(/do not need/)).toBeNull()
})

test('a session that ends while the page is open leads to the login too', async () => {
  const { world, user } = openPage('/overview')
  await screen.findByRole('heading', { name: 'Your setups' })
  world.set({ isLoggedIn: false })
  await press(user, 'Pause Index options')
  await screen.findByRole('link', { name: 'Login with Cirrus' })
})

test('each screen has an address, and back works', async () => {
  const { user } = openPage('/overview')
  await user.click(await screen.findByRole('link', { name: 'Open Index options' }))
  await screen.findByRole('heading', { level: 1, name: 'Index options' })
  expect(window.location.pathname).toBe('/setups/main')
  expect(document.title).toBe('Index options, TradinX')
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('main')))
  await goBack()
  await screen.findByRole('heading', { level: 1, name: 'Overview' })
})

test('rooms and the API are not in the navigation', async () => {
  openPage('/overview')
  const nav = await screen.findByRole('navigation', { name: 'TradinX' })
  expect([...nav.querySelectorAll('a')].map((link) => link.getAttribute('href'))).toEqual(['/overview', '/history', '/settings'])
})

test('an address that does not exist says so', async () => {
  openPage('/rooms')
  await screen.findByRole('heading', { level: 1, name: 'This page is not there' })
})

test('the number of alerts is in the navigation, and never 0 when it is not known', async () => {
  openPage('/history', 'problems')
  await screen.findByRole('link', { name: 'Overview 4 open alerts' })
})

test('without an answer the number of alerts is not known', async () => {
  openPage('/history', 'error')
  await screen.findByRole('link', { name: 'Overview Alerts not known' })
})

test('while the service does not copy, every page says so', async () => {
  openPage('/settings', 'normal', (world) => world.set({ isCopying: false }))
  await screen.findByText('TradinX is not copying right now.')
})

test('a hidden page asks nothing, in none of its parts', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  const { world } = openPage('/setups/main')
  await screen.findByRole('heading', { level: 1, name: 'Index options' })
  const seen = world.requests.length
  await act(() => vi.advanceTimersByTimeAsync(ACCOUNTS_MS + 1000))
  const paths = new Set(world.requests.slice(seen).map((row) => row.path))
  expect(paths).toEqual(new Set(['/accounts', '/alerts', '/me', '/setups/main']))
  act(() => hidePage(true))
  const before = world.requests.length
  await act(() => vi.advanceTimersByTimeAsync(2 * ACCOUNTS_MS))
  expect(world.requests.length).toBe(before)
})

test.each(['__proto__', 'constructor', 'other'])('an ending that is none says nothing: %s', (ending) => {
  openPage(`/?login=${ending}`)
  screen.getByRole('heading', { level: 1 })
  expect(screen.queryByRole('alert')).toBeNull()
})

const withoutAccounts = (world: World) => {
  const handle = world.handle.bind(world)
  world.handle = async (request) => (request.path === '/accounts'
    ? { status: 503, body: { error: { reason: 'notReady', text: 'Not ready.' } } } : handle(request))
  return () => { world.handle = handle }
}

test('without the names of the accounts nothing is exited or stopped, and they are asked for again soon', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  let back = () => {}
  openPage('/setups/main', 'normal', (world) => { back = withoutAccounts(world) })
  await screen.findByText('The names of your accounts are not known now.')
  const buttons = screen.getAllByRole<HTMLButtonElement>('button', { name: /^(Exit all|Stop)/ })
  expect(buttons).toHaveLength(8)
  expect(buttons.every((row) => row.disabled)).toBe(true)
  expect(screen.getAllByRole('heading', { level: 3 })[0]?.textContent).toBe('Account (name not known now)')
  back()
  await act(() => vi.advanceTimersByTimeAsync(ALWAYS_MS + 1000))
  expect((await screen.findByRole<HTMLButtonElement>('button', { name: 'Exit all in Dhan 1190' })).disabled).toBe(false)
  expect(screen.queryByText('The names of your accounts are not known now.')).toBeNull()
})

test('the long ID of an account that is not listed is never on the page', async () => {
  const id = 'BgrDXHirQ7m2k9LpVw3nTzRf5sYc8uJa1eGdKb6xMhN'
  openPage('/setups/main', 'normal', (world) => world.set({
    setups: world.state.setups.map((row) => ({ ...row, followers: row.followers.map((one, i) => (i === 0 ? { ...one, account: id } : one)) })),
  }))
  await screen.findByRole('heading', { level: 3, name: 'Account not listed, BgrDXH' })
  expect(document.body.textContent).not.toContain(id)
})
