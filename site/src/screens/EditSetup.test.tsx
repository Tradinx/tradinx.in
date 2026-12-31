import { act, screen, waitFor, within } from '@testing-library/react'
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

test('combining split orders can be turned on and off later', async () => {
  const { world, user } = openPage('/setups/main/edit', 'normal', (one) => one.set({
    setups: one.state.setups.map((setup) => ({ ...setup, combineMs: 250 })),
  }))
  await press(user, 'Continue')
  expect((await screen.findByRole<HTMLInputElement>('textbox', { name: /Wait for more pieces/ })).value).toBe('0.25')
  await user.click(screen.getByRole('checkbox', { name: /Combine split orders into one/ }))
  for (const _ of [1, 2]) await press(user, 'Continue')
  await screen.findByText('Each piece is copied on its own')
  await press(user, 'Save')
  await screen.findByText('Saved. Changes count from the next entry.')
  expect(saved(world)?.combineMs).toBeNull()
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
  act(() => world.set({ setups: world.state.setups.map((row) => (row.id === 'main' ? { ...row, name: 'Other name', version: '2' } : row)) }))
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
  const lots = screen.getByRole('textbox', { name: /Max open lots/ })
  await user.clear(lots)
  await user.type(lots, '0')
  await screen.findByText('A whole number above 0, or empty')
  expect((await button('Save') as HTMLButtonElement).disabled).toBe(true)
  await user.clear(lots)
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

test('when the API says so first, what was typed stays, and the new state can be loaded', async () => {
  const { world, user } = openPage('/setups/main/followers/upstox')
  const lots = await screen.findByRole<HTMLInputElement>('textbox', { name: /Max open lots/ })
  await user.clear(lots)
  await user.type(lots, '4')
  world.set({ setups: world.state.setups.map((row) => (row.id === 'main' ? { ...row, version: '2', followers: row.followers.map((one) => ({ ...one, maxLots: 9 })) } : row)) })
  await press(user, 'Save')
  await screen.findByText('This setup was changed elsewhere.')
  expect(world.requests.filter((row) => row.method === 'PUT').map((row) => (row.body as { version: string }).version)).toEqual(['1'])
  expect(lots.value).toBe('4')
  await waitFor(async () => expect((await button('Load it again') as HTMLButtonElement).disabled).toBe(false))
  await press(user, 'Load it again')
  await waitFor(() => expect(screen.getByRole<HTMLInputElement>('textbox', { name: /Max open lots/ }).value).toBe('9'))
  await press(user, 'Save')
  await waitFor(() => expect(window.location.pathname).toBe('/setups/main'))
  expect((world.requests.filter((row) => row.method === 'PUT').at(-1)?.body as { version: string }).version).toBe('2')
})

test('taking an account out and in again does not change its size', async () => {
  const { user } = openPage('/setups/main/edit')
  await user.click(await screen.findByRole('checkbox', { name: /Upstox 7734/ }))
  await user.click(await screen.findByRole('checkbox', { name: /Upstox 7734/ }))
  await press(user, 'Continue')
  const row = within(await screen.findByRole('group', { name: /Upstox 7734/ }))
  expect(row.getByRole<HTMLInputElement>('textbox', { name: 'Times the lead' }).value).toBe('0.5')
})

test('a follower cannot be saved once the page has seen a change elsewhere', async () => {
  const { world } = openPage('/setups/main/followers/upstox')
  await button('Save')
  act(() => world.set({ setups: world.state.setups.map((row) => ({ ...row, version: '2' })) }))
  await screen.findByText('This setup was changed elsewhere.', {}, { timeout: 7000 })
  expect((await button('Save') as HTMLButtonElement).disabled).toBe(true)
}, 10_000)

test.each(['/setups/main/followers/upstox', '/setups/main/edit?step=5'])('leaving %s while it saves does not pull back', async (path) => {
  const { world, user } = openPage(path)
  await button('Save')
  const handle = world.handle.bind(world)
  world.handle = async (request) => {
    if (request.method === 'PUT') await new Promise((done) => setTimeout(done, 100))
    return handle(request)
  }
  await press(user, 'Save')
  await user.click(screen.getByRole('link', { name: /^History/ }))
  await screen.findByText(/saved|Saved/)
  expect(window.location.pathname).toBe('/history')
})
