import { act, screen, waitFor } from '@testing-library/react'
import type { UserEvent } from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { dialog, openPage, press } from '../testing/page.tsx'
import { asked } from '../testing/world.ts'

test('it lists the accounts and what each can be', async () => {
  openPage('/settings')
  expect((await screen.findByText('Fyers')).closest('li')?.textContent).toBe('Fyers 0258Follower only')
  expect(screen.getByText('Angel One').closest('li')?.textContent).toBe('Angel One 6402Login needed')
})

test('no accounts yet, and accounts that do not load, are not the same', async () => {
  openPage('/settings', 'empty')
  await screen.findByText('No broker accounts yet')
})

test('accounts that do not load do not look like none', async () => {
  openPage('/settings', 'error')
  await screen.findByRole('heading', { name: 'This page could not load' })
  expect(screen.queryByText('No broker accounts yet')).toBeNull()
})

test('accounts that are seldom asked for are not named as old', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  openPage('/settings')
  await screen.findByText('Fyers')
  await act(() => vi.advanceTimersByTimeAsync(120_000))
  expect(screen.queryByText('TradinX does not answer.')).toBeNull()
})

test('every limit is optional and says so', async () => {
  const { user } = openPage('/settings')
  await screen.findByText('All limits are optional.')
  const fields = screen.getAllByRole<HTMLInputElement>('textbox', { name: /optional/ })
  expect(fields).toHaveLength(4)
  for (const field of fields) await user.clear(field)
  expect(fields.map((field) => [field.placeholder, field.getAttribute('aria-invalid')])).toEqual(fields.map(() => ['No limit', 'false']))
  screen.getByText(/^Kept in this browser/)
})

test('starting limits are kept in this browser and used for a new setup', async () => {
  const { user } = openPage('/settings')
  const lots = await screen.findByRole('textbox', { name: /Max open lots/ })
  await user.clear(lots)
  await user.type(lots, '0')
  await screen.findByText('A whole number above 0, or empty')
  await user.clear(lots)
  await user.type(lots, '7')
  await user.click(screen.getByRole('link', { name: 'New setup' }))
  await user.click(await screen.findByRole('radio', { name: /Kotak Neo/ }))
  await press(user, 'Continue')
  await user.click(await screen.findByRole('checkbox', { name: /Dhan 5560/ }))
  for (const _ of [1, 2]) await press(user, 'Continue')
  expect((await screen.findByRole<HTMLInputElement>('textbox', { name: /Max open lots/ })).value).toBe('7')
})

test('what_is_open_is_asked_first_and_named, before disconnecting', async () => {
  const { world, user } = openPage('/settings')
  await press(user, 'Disconnect from Cirrus')
  const question = await dialog('Disconnect from Cirrus?')
  await waitFor(() => expect(question.getAllByRole('listitem')).toHaveLength(11))
  await user.click(question.getByRole('button', { name: 'Disconnect' }))
  await press(user, 'I have read this')
  await screen.findByRole('heading', { name: 'Trade in one account. Copy it to the rest.' })
  screen.getByText(/TradinX is disconnected from Cirrus/)
  expect(world.requests.filter((row) => row.path === '/disconnect').map((row) => row.body)).toEqual([{ leaveOpen: false }, { leaveOpen: true }])
})

test('before disconnecting it says when not every setup is known', async () => {
  const { user } = openPage('/settings', 'normal', (world) => world.set({ setups: world.state.setups.map((row) => ({ ...row, state: 'unreadable' })) }))
  await press(user, 'Disconnect from Cirrus')
  await (await dialog('Disconnect from Cirrus?')).findByText('What is open is not fully known here now.')
})

test('log out leads home', async () => {
  const { world, user } = openPage('/settings')
  await press(user, 'Log out')
  await screen.findByRole('heading', { name: 'Trade in one account. Copy it to the rest.' })
  expect(asked(world, 'POST')).toEqual(['POST /auth/logout'])
})

const disconnect = async (user: UserEvent) => {
  await press(user, 'Disconnect from Cirrus')
  const question = await dialog('Disconnect from Cirrus?')
  await waitFor(() => expect(question.getAllByRole('listitem').length).toBeGreaterThan(0))
  await user.click(question.getByRole('button', { name: 'Disconnect' }))
  return question
}

test('what stays open after disconnecting is said before anything else, although the login is gone', async () => {
  const { world, user } = openPage('/settings')
  world.settings = { ...world.settings, entryMayFill: true, exitMayBeOut: true }
  await disconnect(user)
  await screen.findByRole('heading', { level: 1, name: 'TradinX is disconnected from Cirrus' })
  expect(screen.getAllByRole('listitem')).toHaveLength(11)
  screen.getByText(/2 lots/, { selector: 'li:first-child b' })
  screen.getByText(/An entry order has already left and can still fill/)
  screen.getByText(/An exit has already left and can still fill/)
  expect(screen.queryByText('You are not logged in')).toBeNull()
  const asked = world.requests.length
  await new Promise((done) => setTimeout(done, 100))
  expect(world.requests).toHaveLength(asked)
  await press(user, 'I have read this')
  await screen.findByText(/TradinX is disconnected from Cirrus. Nothing is copied/)
})

test('when disconnecting is refused half way, it says so and reads the setups again', async () => {
  const { world, user } = openPage('/settings')
  const handle = world.handle.bind(world)
  world.handle = async (request) => {
    if (request.path !== '/disconnect') return handle(request)
    world.set({ setups: world.state.setups.map((row) => ({ ...row, state: 'off' })) })
    const units = [{ ...world.state.setups[0]!.followers[0]!.open![0]!, units: 650, lots: '10' }]
    return { status: 409, body: { error: { reason: 'holdsCopied', text: 'Copied units are still open.', units } } }
  }
  const before = () => asked(world, 'GET').filter((row) => row === 'GET /setups').length
  const seen = before()
  const question = await disconnect(user)
  await question.findByText('10 lots')
  question.getByText('Some setups may be off already.')
  await waitFor(() => expect(before()).toBeGreaterThan(seen))
})

test('log out everywhere leads home', async () => {
  const { world, user } = openPage('/settings')
  await press(user, 'Log out everywhere')
  await screen.findByRole('heading', { name: 'Trade in one account. Copy it to the rest.' })
  expect(asked(world, 'POST')).toEqual(['POST /logout-everywhere'])
})
