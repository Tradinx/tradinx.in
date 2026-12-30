import { act, fireEvent, screen, waitFor } from '@testing-library/react'
import { expect, test } from 'vitest'
import type { World } from '../../fake/world.ts'
import { dialog, noDialog, openPage, press } from '../testing/page.tsx'
import { asked } from '../testing/world.ts'

const bodies = (world: World) => world.requests.filter((row) => row.method !== 'GET').map((row) => row.body)

test('exit now asks first and sends once', async () => {
  const { world, user } = openPage('/setups/main', 'problems')
  await press(user, 'Exit now')
  const question = await dialog('Exit now?')
  question.getByText(/to Fyers 0258 again at market price/)
  await user.dblClick(question.getByRole('button', { name: 'Exit now' }))
  await screen.findByText(/The exit is on its way/)
  expect(asked(world, 'POST')).toEqual(['POST /alerts/exit/exit'])
  expect(bodies(world)).toEqual([{ seen: 'exit-1', numbersSeen: null }])
})

test('sold options without their cover are bought back, and nothing else is offered', async () => {
  const { world, user } = openPage('/setups/main', 'problems', (world) => {
    const row = world.state.alerts.find(({ id }) => id === 'exit')!
    world.set({ alerts: [{ ...row, kind: 'coverMissing', title: 'Nothing limits the loss of sold options', can: ['exit'] }] })
  })
  await screen.findByText('Nothing limits the loss of sold options')
  expect(screen.queryByRole('button', { name: 'Mark as done' })).toBeNull()
  await press(user, 'Exit now')
  const question = await dialog('Exit now?')
  question.getByText(/buys back the sold units without cover in Fyers 0258 at market price\. Only what was copied is closed/)
  await user.click(question.getByRole('button', { name: 'Exit now' }))
  await screen.findByText(/The exit is on its way/)
  expect(asked(world, 'POST')).toEqual(['POST /alerts/exit/exit'])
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
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: null }])
  await user.click(question.getByRole('button', { name: row.anyway }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: null }, { seen: `${row.id}-1`, numbersSeen: 'holds 60' }])
})

test.each(ACTS)('$act: other numbers by then are shown, and it waits again', async (row) => {
  const { world, user, question } = await actOn(row, 'doesNotFit')
  await question.findByText(/holds 60 units/)
  world.settings = { ...world.settings, holds: 90 }
  await user.click(question.getByRole('button', { name: row.anyway }))
  await question.findByText(/holds 90 units/)
  question.getByText('The numbers have changed.')
  expect(question.queryByText(/holds 60 units/)).toBeNull()
  expect(bodies(world)).toHaveLength(2)
  await user.click(question.getByRole('button', { name: row.anyway }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world).at(-1)).toEqual({ seen: `${row.id}-1`, numbersSeen: 'holds 90' })
})

test.each(ACTS)('$act on an alert that has changed shows the new one, and sends only that', async (row) => {
  const { world, user, question } = await actOn(row, 'changed')
  await question.findByText('This alert has changed.')
  question.getByText(/Now 2 lots are open in Upstox 7734/)
  expect(bodies(world)).toHaveLength(1)
  await user.click(question.getByRole('button', { name: row.button }))
  await waitFor(() => expect(noDialog()).toBe(true))
  expect(bodies(world)).toEqual([{ seen: `${row.id}-1`, numbersSeen: null }, { seen: `${row.id}-2`, numbersSeen: null }])
})

test.each(ACTS)('$act: cancelling after the numbers sends nothing more', async (row) => {
  const { world, user, question } = await actOn(row, 'doesNotFit')
  await question.findByText(/holds 60 units/)
  await user.click(question.getByRole('button', { name: 'Cancel' }))
  expect(noDialog()).toBe(true)
  expect(bodies(world)).toHaveLength(1)
})

test.each(ACTS)('$act: a double click does not agree to a changed alert', async (row) => {
  const { world, question } = await actOn(row, 'changed')
  await question.findByText('This alert has changed.')
  fireEvent.click(question.getByRole('button', { name: row.button }), { detail: 2 })
  await act(() => new Promise((done) => setTimeout(done, 50)))
  expect(bodies(world)).toHaveLength(1)
  question.getByText('This alert has changed.')
})

test('the yes is for the text in the question, not for one that came since', async () => {
  const { world, user } = openPage('/setups/main', 'problems', (one) => one.set({ alerts: one.state.alerts.filter((row) => row.id === 'exit') }))
  await press(user, 'Exit now')
  const question = await dialog('Exit now?')
  act(() => world.set({ alerts: world.state.alerts.map((row) => ({ ...row, seen: 'exit-9', text: 'Newer text.' })) }))
  await screen.findByText('Newer text.', {}, { timeout: 7000 })
  expect(question.queryByText(/Newer text/)).toBeNull()
  await user.click(question.getByRole('button', { name: 'Exit now' }))
  await question.findByText(/Newer text/)
  expect(bodies(world)).toEqual([{ seen: 'exit-1', numbersSeen: null }])
}, 12_000)

test('a question that the browser closes during a change opens again and shows the refusal', async () => {
  const { world, user } = openPage('/setups/main', 'problems')
  await press(user, 'Exit now')
  const question = await dialog('Exit now?')
  let answer: (reply: { status: number; body: unknown }) => void = () => undefined
  world.handle = () => new Promise((done) => { answer = done })
  await user.click(question.getByRole('button', { name: 'Exit now' }))
  const element = screen.getByRole<HTMLDialogElement>('dialog')
  fireEvent(element, new Event('cancel', { cancelable: true }))
  expect(element.open).toBe(true)
  // Chromium does not let a page refuse the second Escape.
  act(() => {
    element.close()
    element.dispatchEvent(new Event('close'))
  })
  expect(element.open).toBe(true)
  await act(async () => answer({ status: 503, body: { error: { reason: 'notReady', text: 'Try again in a minute.' } } }))
  await question.findByText('Try again in a minute.')
})

test('units that are not gone after all are told as that, and nothing else', async () => {
  const { world, user } = openPage('/setups/main', 'problems', (one) => {
    one.set({ alerts: one.state.alerts.slice(0, 1).map((row) => ({ ...row, kind: 'exitedTooMuch', can: ['done', 'stillThere'] })) })
  })
  await press(user, 'They are still there')
  const question = await dialog('Are these units still there?')
  await user.click(question.getByRole('button', { name: 'They are still there' }))
  await screen.findByText(/Nothing was changed/)
  expect(asked(world, 'POST')).toEqual(['POST /alerts/exit/done'])
  expect(bodies(world)).toEqual([{ seen: 'exit-1', numbersSeen: null, stillThere: true }])
})

test('units that an earlier exit may have closed are told', async () => {
  const { user } = openPage('/setups/main', 'problems', (world) => {
    world.settings = { ...world.settings, inDoubt: 65 }
  })
  await press(user, 'Exit now')
  await user.click((await dialog('Exit now?')).getByRole('button', { name: 'Exit now' }))
  await screen.findByText(/An earlier exit may have closed 65 more/)
})
