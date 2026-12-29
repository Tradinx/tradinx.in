import { act, screen, waitFor } from '@testing-library/react'
import { expect, test } from 'vitest'
import type { FollowerInput, SetupInput } from '../api/types.ts'
import { button, openPage, press } from '../testing/page.tsx'

const saved = (world: { requests: { method: string; body: unknown }[] }) => world.requests.find((row) => row.method === 'PUT')?.body as SetupInput | undefined

test('it begins with the followers, and the lead stays the same', async () => {
  const { user } = openPage('/setups/main/edit')
  await screen.findByRole('heading', { level: 1, name: 'Edit Index options' })
  await screen.findByRole('heading', { name: 'Which accounts should copy it?' })
  await press(user, 'Lead')
  await screen.findByRole('heading', { name: 'The lead stays the same' })
})

test('limits that differ stay as they are', async () => {
  const { world, user } = openPage('/setups/main/edit', 'normal', (one) => one.set({
    setups: one.state.setups.map((setup) => ({ ...setup, followers: setup.followers.map((row, i) => ({ ...row, maxLots: 5 + i })) })),
  }))
  for (const _ of [1, 2]) await press(user, 'Continue')
  await screen.findByText('The accounts have different limits.')
  await press(user, 'Continue')
  await press(user, 'Save')
  await screen.findByText('Saved. Changes count from the next entry.')
  expect(saved(world)?.followers.map((row: FollowerInput) => row.maxLots)).toEqual([5, 6, 7, 8])
  expect(window.location.pathname).toBe('/setups/main')
})

test('an account that still holds copied units cannot be taken out, and they are named', async () => {
  const { user } = openPage('/setups/main/edit')
  await user.click(await screen.findByRole('checkbox', { name: /Upstox 7734/ }))
  for (const _ of [1, 2, 3]) await press(user, 'Continue')
  await press(user, 'Save')
  await screen.findByText(/BANKNIFTY 29 Dec 59500 CE in Upstox 7734/)
  await screen.findByText(/Exit them first/)
})

test('a setup that was changed elsewhere meanwhile is not overwritten unseen', async () => {
  const { world, user } = openPage('/setups/main/edit')
  for (const _ of [1, 2, 3]) await press(user, 'Continue')
  act(() => world.set({ setups: world.state.setups.map((row) => (row.id === 'main' ? { ...row, name: 'Other name' } : row)) }))
  await screen.findByText('This setup was changed elsewhere.', {}, { timeout: 7000 })
  expect((await button('Save') as HTMLButtonElement).disabled).toBe(true)
  await press(user, 'Load it again')
  await screen.findByRole('heading', { level: 1, name: 'Edit Other name' })
  expect(saved(world)).toBeUndefined()
}, 12_000)

test('a follower: its size and limits change, the others stay', async () => {
  const { world, user } = openPage('/setups/main/followers/upstox')
  await screen.findByRole('heading', { level: 1, name: 'Upstox 7734' })
  await user.selectOptions(screen.getByRole('combobox', { name: 'Size by' }), 'Fixed lots')
  const lots = screen.getByRole('spinbutton', { name: /Max open lots/ })
  await user.clear(lots)
  await screen.findByText('A whole number above 0')
  expect((await button('Save') as HTMLButtonElement).disabled).toBe(true)
  await user.type(lots, '4')
  await press(user, 'Save')
  await waitFor(() => expect(window.location.pathname).toBe('/setups/main'))
  const followers = saved(world)?.followers
  expect(followers?.[1]).toMatchObject({ account: 'upstox', size: { fixedLots: 1 }, maxLots: 4 })
  expect(followers?.[0]).toMatchObject({ account: 'dhan', size: { multiplier: '1' }, maxLots: 20 })
  expect(followers?.[0]).not.toHaveProperty('open')
})

test('a follower that is not in the setup says so', async () => {
  openPage('/setups/main/followers/kotak')
  await screen.findByRole('heading', { level: 1, name: 'This account is not there' })
})
