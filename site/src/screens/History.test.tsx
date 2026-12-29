import { fireEvent, screen, waitFor, within } from '@testing-library/react'
import { expect, test } from 'vitest'
import { indiaDay } from '../format.ts'
import { openPage, press } from '../testing/page.tsx'

const rows = async () => within(await screen.findByRole('table')).getAllByRole('row').slice(1)

test('it shows all copies of today, with their prices', async () => {
  openPage('/history')
  expect(await rows()).toHaveLength(20)
  expect((await rows())[0]?.textContent).toBe('11:42:09Dhan 1190Buy 1 of 2 lots BANKNIFTY 29 Dec 59500 CEPartly copiedPrice moved before the rest filled402.95+0.450.6s')
})

test('the filters are in the address, so that a reload keeps them', async () => {
  const { user } = openPage('/history?state=skipped')
  await waitFor(async () => expect(await rows()).toHaveLength(1))
  await user.selectOptions(screen.getByRole('combobox', { name: 'Result' }), 'All results')
  await user.selectOptions(screen.getByRole('combobox', { name: 'Account' }), 'Dhan 1190')
  await waitFor(async () => expect(await rows()).toHaveLength(5))
  expect(window.location.search).toBe('?account=dhan')
})

test('nothing on a day, and nothing that matches', async () => {
  openPage('/history?day=2026-01-05')
  await screen.findByText('Nothing was copied on 5 January.')
  fireEvent.change(screen.getByLabelText('Day'), { target: { value: indiaDay(Date.now()) } })
  expect(await rows()).toHaveLength(20)
})

test('a filter without a match does not say that nothing was copied', async () => {
  openPage('/history?state=waiting')
  await screen.findByText('No orders match. Try another account or result.')
})

test('each cell says what it is, also where the table is shown as blocks', async () => {
  openPage('/history')
  const cells = within((await rows())[0]!).getAllByRole('cell')
  expect(cells.map((cell) => cell.dataset.label)).toEqual(['Time', 'Account', 'Order', 'Result', 'Price', 'From lead', 'Delay'])
})

test('more than one page', async () => {
  const { user } = openPage('/history', 'normal', (world) => world.set({
    copies: Array.from({ length: 130 }, (_, i) => ({ ...world.state.copies[3]!, id: `c${i}` })),
  }))
  await screen.findByText(/The newest 100 orders/)
  await press(user, 'Show more')
  await waitFor(async () => expect(await rows()).toHaveLength(130))
  expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull()
})

test('an address with a day that is none shows today', async () => {
  openPage('/history?day=yesterday&state=nonsense')
  expect(await rows()).toHaveLength(20)
})

test('it can fail and be tried again', async () => {
  const { world, user } = openPage('/history', 'error')
  await screen.findByRole('heading', { name: 'This page could not load' })
  world.set({ isAway: false })
  await press(user, 'Try again')
  expect(await rows()).toHaveLength(20)
})
