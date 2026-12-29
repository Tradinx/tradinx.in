import { screen, waitFor } from '@testing-library/react'
import { expect, test } from 'vitest'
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

test('starting limits are kept in this browser and used for a new setup', async () => {
  const { user } = openPage('/settings')
  const lots = await screen.findByRole('spinbutton', { name: /Max open lots/ })
  await user.clear(lots)
  await screen.findByText('A whole number above 0')
  await user.type(lots, '7')
  await user.click(screen.getByRole('link', { name: 'New setup' }))
  await user.click(await screen.findByRole('radio', { name: /Kotak Neo/ }))
  await press(user, 'Continue')
  await user.click(await screen.findByRole('checkbox', { name: /Dhan 5560/ }))
  for (const _ of [1, 2]) await press(user, 'Continue')
  expect((await screen.findByRole<HTMLInputElement>('spinbutton', { name: /Max open lots/ })).value).toBe('7')
})

test('what_is_open_is_asked_first_and_named, before disconnecting', async () => {
  const { world, user } = openPage('/settings')
  await press(user, 'Disconnect from Cirrus')
  const question = await dialog('Disconnect from Cirrus?')
  await waitFor(() => expect(question.getAllByRole('listitem')).toHaveLength(11))
  await user.click(question.getByRole('button', { name: 'Disconnect' }))
  await screen.findByRole('heading', { name: 'Trade in one account. Copy it to the rest.' })
  screen.getByText(/TradinX is disconnected from Cirrus/)
  expect(world.requests.find((row) => row.path === '/disconnect')?.body).toEqual({ leaveOpen: true })
})

test('log out leads home', async () => {
  const { world, user } = openPage('/settings')
  await press(user, 'Log out')
  await screen.findByRole('heading', { name: 'Trade in one account. Copy it to the rest.' })
  expect(asked(world, 'POST')).toEqual(['POST /auth/logout'])
})
