import { act, screen, waitFor, within } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import type { SetupDetail } from '../../src/api/types.ts'
import type { World } from '../../fake/world.ts'
import { dialog, noDialog, openPage, press } from '../testing/page.tsx'
import { asked } from '../testing/world.ts'

const card = async (name: RegExp) => {
  const heading = await screen.findByRole('heading', { level: 3, name })
  return within(heading.closest('article')!)
}
const change = (world: World, edit: Partial<SetupDetail>) =>
  world.set({ setups: world.state.setups.map((row) => (row.id === 'main' ? { ...row, ...edit } : row)) })
const bodies = (world: World) => world.requests.filter((row) => row.method !== 'GET').map((row) => row.body)

test('it shows the lead, each follower and the live feed', async () => {
  openPage('/setups/main')
  await screen.findByRole('heading', { level: 1, name: 'Index options' })
  const lead = within(screen.getByRole('region', { name: 'Lead' }))
  lead.getByText('Zerodha 4821')
  lead.getByText('Order feed connected')
  lead.getByText('5 lots')
  const dhan = await card(/Dhan 1190/)
  dhan.getByText('1x the lead')
  dhan.getByText('+₹4,219')
  dhan.getByText('4 lots')
  dhan.getByText('Copying')
  screen.getByText('Prices from Cirrus, as of 12:52:10')
  const fills = within(screen.getByRole('log', { name: 'Live feed' })).getAllByRole('listitem').filter((row) => row.querySelector('ul'))
  expect(fills).toHaveLength(5)
  expect(fills[0]?.textContent).toContain('BuyBANKNIFTY 29 Dec 59500 CEat 402.50')
  expect(fills[0]?.textContent).toContain('1 of 2 lots402.95, 0.6s')
})

test('problems: what is not known is never 0, and the loss stop says that exits go on', async () => {
  openPage('/setups/main', 'problems')
  expect((await card(/Upstox/)).getByText('Net P&L').parentElement?.textContent).toBe('Net P&LNot known')
  const paper = await card(/Paper account/)
  paper.getByText('Paused until tomorrow')
  paper.getByText('The ₹10,000 daily loss stop was hit. Exits are still copied.')
  expect(paper.queryByRole('button', { name: /Pause/ })).toBeNull()
  const alerts = within(screen.getByRole('region', { name: 'Alerts' }))
  expect(alerts.getAllByRole('heading').map((row) => row.textContent)).toEqual(['Exit needed', 'Result not known', 'Daily loss stop hit'])
})

test('without a connection the lead does not look as if it held nothing', async () => {
  openPage('/setups/main', 'feed', (world) => change(world, { leadOpen: [], leadPnl: null }))
  const lead = within(await screen.findByRole('region', { name: 'Lead' }))
  lead.getByText('No connection. Nothing is copied until it is back.')
  expect(lead.getAllByText('Not known')).toHaveLength(2)
  screen.getByRole('heading', { name: 'No live connection to Cirrus' })
})

test('an address without a setup says so', async () => {
  openPage('/setups/nobody')
  await screen.findByRole('heading', { level: 1, name: 'This setup is not there' })
})

test('while it is on it asks every 2 seconds, else every 5', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  const { world } = openPage('/setups/main')
  await screen.findByRole('heading', { level: 1, name: 'Index options' })
  const count = () => asked(world, 'GET').filter((row) => row === 'GET /setups/main').length
  const start = count()
  await act(() => vi.advanceTimersByTimeAsync(10_000))
  expect(count() - start).toBeGreaterThanOrEqual(4)
  change(world, { state: 'off' })
  await act(() => vi.advanceTimersByTimeAsync(2500))
  const off = count()
  await act(() => vi.advanceTimersByTimeAsync(10_000))
  expect(count() - off).toBeLessThanOrEqual(2)
})

test('what_is_open_is_asked_first_and_named, before turning off', async () => {
  const { world, user } = openPage('/setups/main')
  await press(user, 'Turn off Index options')
  const question = await dialog('Turn off Index options?')
  expect(question.getAllByRole('listitem')).toHaveLength(10)
  question.getByText(/BANKNIFTY 29 Dec 59500 CE in Upstox 7734/)
  expect(asked(world, 'POST')).toEqual([])
  await user.click(question.getByRole('button', { name: 'Turn off' }))
  await screen.findByText('This setup is off.')
  expect(bodies(world)).toEqual([{ leaveOpen: true }])
  expect(noDialog()).toBe(true)
})

test('cancel sends nothing', async () => {
  const { world, user } = openPage('/setups/main')
  await press(user, 'Turn off Index options')
  await user.click((await dialog('Turn off Index options?')).getByRole('button', { name: 'Cancel' }))
  expect(noDialog()).toBe(true)
  await waitFor(() => expect(document.activeElement?.textContent).toBe('Turn off'))
  expect(asked(world, 'POST')).toEqual([])
})

test('units that the page did not know are named before anything is left open', async () => {
  const { world, user } = openPage('/setups/main', 'normal', (one) => change(one, { followers: one.state.setups[0]!.followers.map((row) => ({ ...row, open: [] })) }))
  await press(user, 'Turn off Index options')
  const question = await dialog('Turn off Index options?')
  expect(question.queryAllByRole('listitem')).toHaveLength(0)
  // A copy fills between what the page shows and what the user sends.
  const handle = world.handle.bind(world)
  world.handle = async (request) => {
    if (request.method === 'POST' && !(request.body as { leaveOpen: boolean }).leaveOpen) {
      const units = [{ account: 'dhan', instrument: 'x', name: 'NIFTY 29 Dec 26200 CE', units: 65, lots: '1', isSold: true }]
      return { status: 409, body: { error: { reason: 'holdsCopied', text: 'Still open.', units } } }
    }
    return handle(request)
  }
  await user.click(question.getByRole('button', { name: 'Turn off' }))
  await question.findByText('What is open has changed.')
  expect(question.getByRole('listitem').textContent).toBe('1 lot sold of NIFTY 29 Dec 26200 CE in Dhan 1190')
  await user.click(question.getByRole('button', { name: 'Turn off' }))
  await screen.findByText('This setup is off.')
  expect(world.requests.filter((row) => row.method === 'POST').at(-1)?.body).toEqual({ leaveOpen: true })
})

test('when what is open changes while the question is there, it is asked again', async () => {
  const { world, user } = openPage('/setups/main')
  await press(user, 'Turn off Index options')
  const question = await dialog('Turn off Index options?')
  const followers = world.state.setups[0]!.followers
  act(() => change(world, { followers: followers.map((row) => (row.account === 'dhan' ? { ...row, open: [] } : row)) }))
  await screen.findByText('0 lots', {}, { timeout: 4000 })
  await user.click(question.getByRole('button', { name: 'Turn off' }))
  await question.findByText('What is open has changed.')
  expect(question.getAllByRole('listitem')).toHaveLength(7)
  expect(asked(world, 'POST')).toEqual([])
})

test('turning_on_survives_a_reload', async () => {
  openPage('/setups/main', 'normal', (world) => change(world, { state: 'off', start: { state: 'underWay' } }))
  await screen.findByText('Turning on.')
  expect(screen.queryByRole('button', { name: /Turn on/ })).toBeNull()
  screen.getByRole('button', { name: 'Turn off Index options' })
})

test('a start that has worked is told, and one that failed says why', async () => {
  const off = (world: World) => change(world, { state: 'off', followers: world.state.setups[0]!.followers.map((row) => ({ ...row, open: [] })) })
  const { user } = openPage('/setups/main', 'normal', (world) => {
    off(world)
    world.settings = { ...world.settings, workMs: 0 }
  })
  await press(user, 'Turn on Index options')
  await screen.findByText('Copying is on. Only new orders will be copied.', {}, { timeout: 7000 })
}, 10_000)

test('a start that failed over open units leads to the same question', async () => {
  const units = [{ account: 'dhan', instrument: 'x', name: 'NIFTY 29 Dec 26200 CE', units: 65, lots: '1', isSold: false }]
  const { world, user } = openPage('/setups/main', 'normal', (one) => change(one, {
    state: 'off', followers: [], start: { state: 'failed', error: { reason: 'holdsCopied', text: 'Copied units are still open.', units } },
  }))
  await screen.findByText('It was not turned on.')
  await press(user, 'Turn on anyway')
  const question = await dialog('Copied trades are still open')
  question.getByText(/NIFTY 29 Dec 26200 CE in Dhan 1190/)
  await user.click(question.getByRole('button', { name: 'Turn on anyway' }))
  await waitFor(() => expect(bodies(world)).toEqual([{ leaveOpen: true }]))
})

test('stop names what stays open, and exit all what is closed', async () => {
  const { world, user } = openPage('/setups/main')
  await press(user, 'Stop Upstox 7734')
  const stop = await dialog('Stop copying to Upstox 7734?')
  expect(stop.getAllByRole('listitem')).toHaveLength(2)
  await user.click(stop.getByRole('button', { name: 'Cancel' }))
  await press(user, 'Exit all in Upstox 7734')
  const exit = await dialog('Exit all copied positions in Upstox 7734?')
  expect(exit.getAllByRole('listitem')).toHaveLength(2)
  await user.dblClick(exit.getByRole('button', { name: 'Exit all' }))
  await screen.findByText('The exit is on its way. Copying to this account stops.')
  expect(asked(world, 'POST')).toEqual(['POST /setups/main/followers/upstox/exit'])
})

test('a change without an answer says that it may have been done', async () => {
  const { world, user } = openPage('/setups/main')
  await screen.findByRole('heading', { level: 1 })
  world.set({ isAway: true })
  await press(user, 'Pause Dhan 1190')
  await screen.findByText(/It may have been done all the same/)
  expect((await card(/Dhan 1190/)).getByText('4 lots')).toBeTruthy()
})

test('exit now asks first and sends once', async () => {
  const { world, user } = openPage('/setups/main', 'problems')
  await press(user, 'Exit now')
  const question = await dialog('Exit now?')
  question.getByText(/to Fyers 0258 again at market price/)
  await user.dblClick(question.getByRole('button', { name: 'Exit now' }))
  await screen.findByText(/The exit is on its way/)
  expect(asked(world, 'POST')).toEqual(['POST /alerts/exit/exit'])
  expect(bodies(world)).toEqual([{ seen: 'exit-1', numbersSeen: false }])
})

const ACTS = [
  { act: 'done', id: 'unknown', button: 'Mark as done', title: 'Mark this as done?', about: /will not exit these units/, anyway: 'Mark as done anyway' },
  { act: 'exit', id: 'exit', button: 'Exit now', title: 'Exit now?', about: /to Fyers 0258 again at market price/, anyway: 'Exit anyway' },
]

const actOn = async ({ id, button: name, title, about }: (typeof ACTS)[number], alertError: 'doesNotFit' | 'changed') => {
  const opened = openPage('/setups/main', 'problems', (world) => {
    world.settings = { ...world.settings, alertError }
    world.set({ alerts: world.state.alerts.filter((row) => row.id === id) })
  })
  await press(opened.user, name)
  const question = await dialog(title)
  question.getByText(about)
  await opened.user.click(question.getByRole('button', { name }))
  return { ...opened, question }
}

test.each(ACTS)('$act that does not fit shows the numbers, and the user decides again', async (row) => {
  const { world, user, question } = await actOn(row, 'doesNotFit')
  await question.findByText(/holds 60 units, but without these units it should hold 30/)
  question.getByText(/BANKNIFTY 29 Dec 59500 CE in Upstox 7734$/, { selector: 'li' })
  expect(question.queryByText(/Only what was copied is closed/)).toBeNull()
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: false }])
  await user.click(question.getByRole('button', { name: row.anyway }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: false }, { seen: `${row.id}-1`, numbersSeen: true }])
})

test.each(ACTS)('$act on an alert that has changed shows the new one, and sends only that', async (row) => {
  const { world, user, question } = await actOn(row, 'changed')
  await question.findByText('This alert has changed.')
  question.getByText(/Now 2 lots are open in Upstox 7734/)
  expect(bodies(world)).toHaveLength(1)
  await user.click(question.getByRole('button', { name: row.button }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: false }, { seen: `${row.id}-2`, numbersSeen: false }])
})

test.each(ACTS)('$act: cancelling after the numbers sends nothing more', async (row) => {
  const { world, user, question } = await actOn(row, 'doesNotFit')
  await question.findByText(/holds 60 units/)
  await user.click(question.getByRole('button', { name: 'Cancel' }))
  expect(noDialog()).toBe(true)
  expect(bodies(world)).toHaveLength(1)
})

test('an answer that cannot be shown never looks like a page without positions', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined)
  openPage('/setups/main', 'normal', (world) => change(world, { followers: [{ account: 'dhan' } as never] }))
  await screen.findByRole('heading', { name: 'This page cannot be shown' })
})
