import { screen, waitFor, within } from '@testing-library/react'
import { expect, test } from 'vitest'
import type { Follower, OpenUnits } from '../../src/api/types.ts'
import type { World } from '../../fake/world.ts'
import { dialog, openPage, press } from '../testing/page.tsx'

/** Sets what is open in all followers of all setups. */
const setOpen = (open: (row: Follower) => OpenUnits[] | null) => (world: World) =>
  world.set({ setups: world.state.setups.map((row) => ({ ...row, followers: row.followers.map((one) => ({ ...one, open: open(one) })) })) })
const noneKnown = setOpen(() => null)
const bodies = (world: World) => world.requests.filter((row) => row.method !== 'GET').map((row) => row.body)

test('a follower whose open units are not known says so, and can still exit', async () => {
  const { user } = openPage('/setups/main', 'normal', noneKnown)
  const card = within((await screen.findByRole('heading', { level: 3, name: /Dhan 1190/ })).closest('article')!)
  expect(card.getByText('Open').parentElement?.textContent).toBe('OpenNot known')
  for (const [name, title] of [['Stop Dhan 1190', /Stop copying/], ['Exit all in Dhan 1190', /Exit all copied/]] as const) {
    await press(user, name)
    const question = await dialog(title)
    question.getByText('What is open in Dhan 1190 is not known.')
    await user.click(question.getByRole('button', { name: 'Cancel' }))
  }
})

test.each([
  ['turning off', '/setups/main', 'Turn off Index options', 'Turn off Index options?', 'Turn off', /Dhan 1190, Upstox 7734, Fyers 0258 and Paper account practice 1/],
  ['deleting', '/overview', 'Delete Practice run', 'Delete this setup?', 'Delete', /practice 3/],
  ['disconnecting', '/settings', 'Disconnect from Cirrus', 'Disconnect from Cirrus?', 'Disconnect', /Dhan 1190/],
] as const)('before %s, units that are not known are never left out, and asked about again', async (_, path, name, title, yes, where) => {
  const { world, user } = openPage(path, 'normal', noneKnown)
  await screen.findByRole('heading', { level: 1 })
  await press(user, name)
  const question = await dialog(title)
  await waitFor(() => expect(question.getByText(/^What is open in/).textContent).toMatch(where))
  question.getByText('Check your broker’s app before you go on.')
  await user.click(question.getByRole('button', { name: yes }))
  await question.findByText('Which units these are is not known.')
  question.getByText(/^What is open in/)
  expect(bodies(world)).toEqual([{ leaveOpen: false }])
  await user.click(await question.findByRole('button', { name: yes }))
  await waitFor(() => expect(bodies(world)).toEqual([{ leaveOpen: false }, { leaveOpen: false }, { leaveOpen: true }]))
})

test('before turning on, units that are not known are asked about again', async () => {
  const { world, user } = openPage('/overview', 'normal', (one) => {
    noneKnown(one)
    one.settings = { ...one.settings, workMs: 0 }
  })
  await press(user, 'Turn on Practice run')
  const question = await dialog('Copied trades may still be open')
  question.getByText(/^What is open in .*practice 3/)
  await user.click(question.getByRole('button', { name: 'Turn on anyway' }))
  await screen.findByText('It was not turned on.')
  expect(bodies(world)).toEqual([{ leaveOpen: false }])
  await press(user, 'Turn on anyway')
  const again = await dialog('Copied trades are still open')
  again.getByText('Which units these are is not known.')
  await user.click(again.getByRole('button', { name: 'Turn on anyway' }))
  await waitFor(() => expect(bodies(world)).toEqual([{ leaveOpen: false }, { leaveOpen: true }]))
})

test('known units are named beside an account that is not known', async () => {
  const { user } = openPage('/setups/main', 'normal', setOpen((row) => (row.account === 'fyers' ? null : row.open)))
  await press(user, 'Turn off Index options')
  const question = await dialog('Turn off Index options?')
  expect(question.getAllByRole('listitem')).toHaveLength(8)
  question.getByText('What is open in Fyers 0258 is not known.')
})

test('after turning off, what is not known and an entry on its way are said', async () => {
  const { world, user } = openPage('/setups/main', 'normal', noneKnown)
  world.settings = { ...world.settings, entryMayFill: true }
  await press(user, 'Turn off Index options')
  const question = await dialog('Turn off Index options?')
  await user.click(question.getByRole('button', { name: 'Turn off' }))
  await question.findByText('Which units these are is not known.')
  await user.click(await question.findByRole('button', { name: 'Turn off' }))
  await screen.findByText('This setup is off.')
  screen.getByText(/What is still open is not known/)
  screen.getByText(/An entry order has already left and can still fill/)
})

test('a setup that is off does not look closed when that is not known', async () => {
  openPage('/overview', 'normal', noneKnown)
  await screen.findByText(/What is still open in Paper account practice 3 is not known/)
})

test('the product is told only where an instrument is open in both', async () => {
  const both = setOpen((row) => (row.account === 'dhan' && row.open ? [...row.open, { ...row.open[0]!, product: 'carryForward' }] : row.open))
  const { user } = openPage('/setups/main', 'normal', both)
  await press(user, 'Stop Dhan 1190')
  const items = (await dialog(/Stop copying/)).getAllByRole('listitem').map((row) => row.textContent)
  expect(items).toEqual([
    '2 lots of NIFTY 29 Dec 26200 CE (Intraday) in Dhan 1190',
    '1 lot of NIFTY 29 Dec 26000 PE in Dhan 1190',
    '1 lot of BANKNIFTY 29 Dec 59500 CE in Dhan 1190',
    '2 lots of NIFTY 29 Dec 26200 CE (Carry forward) in Dhan 1190',
  ])
})

test('when the size of the lead is not known, the feed gives none', async () => {
  openPage('/setups/main', 'normal', (world) => world.set({ copies: world.state.copies.map((row) => ({ ...row, leadUnits: null, leadLots: null })) }))
  const feed = await screen.findByRole('log', { name: 'Live feed' })
  expect(feed.textContent).toContain('11:42:09BuyBANKNIFTY 29 Dec 59500 CE')
})
