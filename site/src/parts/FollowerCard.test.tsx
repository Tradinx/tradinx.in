import { screen, waitFor } from '@testing-library/react'
import { expect, test } from 'vitest'
import type { FollowerState } from '../api/types.ts'
import type { World } from '../../fake/world.ts'
import { dialog, noDialog, openPage, press } from '../testing/page.tsx'

const bodies = (world: World) => world.requests.filter((row) => row.method !== 'GET').map((row) => row.body)

const withState = (state: FollowerState) => (world: World) =>
  world.set({ setups: world.state.setups.map((row) => ({ ...row, followers: row.followers.map((one) => (one.account === 'upstox' ? { ...one, state } : one)) })) })

test('stopping says yes only to the units that were shown', async () => {
  const { world, user } = openPage('/setups/main')
  await press(user, 'Stop Upstox 7734')
  const question = await dialog('Stop copying to Upstox 7734?')
  await user.click(question.getByRole('button', { name: 'Stop copying' }))
  await screen.findByText('Copying to Upstox 7734 is stopped')
  expect(bodies(world)).toEqual([{ leaveOpen: false }, { leaveOpen: true }])
})

test('an account that has stopped is asked about its old units before it copies again', async () => {
  const { world, user } = openPage('/setups/main', 'normal', withState('stopped'))
  await press(user, 'Resume Upstox 7734')
  const question = await dialog('Resume copying to Upstox 7734?')
  expect(question.getAllByRole('listitem')).toHaveLength(2)
  expect(bodies(world)).toEqual([{ leaveOpen: false }])
  await user.click(question.getByRole('button', { name: 'Resume' }))
  await screen.findByText('Copying to Upstox 7734 is on for new orders')
  expect(bodies(world).at(-1)).toEqual({ leaveOpen: true })
})

test('exit all that does not fit shows the numbers, and goes only after a yes to them', async () => {
  const { world, user } = openPage('/setups/main', 'normal', (one) => {
    one.settings = { ...one.settings, alertError: 'doesNotFit' }
  })
  await press(user, 'Exit all in Upstox 7734')
  const question = await dialog('Exit all copied positions in Upstox 7734?')
  await user.click(question.getByRole('button', { name: 'Exit all' }))
  await question.findByText(/holds 60 units/)
  world.settings = { ...world.settings, holds: 90 }
  await user.click(question.getByRole('button', { name: 'Exit anyway' }))
  await question.findByText(/holds 90 units/)
  question.getByText('The numbers have changed.')
  await user.click(question.getByRole('button', { name: 'Exit anyway' }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world)).toEqual([{ numbersSeen: null }, { numbersSeen: 'holds 60' }, { numbersSeen: 'holds 90' }])
})

test('an account that is being exited can only be stopped', async () => {
  openPage('/setups/main', 'normal', withState('leaving'))
  await screen.findByText('Exiting, then stops')
  expect(screen.queryByRole('button', { name: /(Pause|Resume) Upstox 7734/ })).toBeNull()
  expect((await screen.findByRole('button', { name: 'Exit all in Upstox 7734' })).hasAttribute('disabled')).toBe(true)
  expect((await screen.findByRole('button', { name: 'Stop Upstox 7734' })).hasAttribute('disabled')).toBe(false)
})
