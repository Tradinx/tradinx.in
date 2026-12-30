import { screen } from '@testing-library/react'
import { expect, test } from 'vitest'
import type { Copy } from '../api/types.ts'
import { openPage } from '../testing/page.tsx'

const openFeed = (change: Partial<Copy>) =>
  openPage('/setups/main', 'normal', (world) => world.set({ copies: world.state.copies.slice(0, 1).map((row) => ({ ...row, leadPrice: null, ...change })) }))

test('an exit that TradinX makes by itself names no price of the lead', async () => {
  openFeed({ isEntry: false, side: 'sell', leadUnits: null, leadLots: null })
  await screen.findByText('Exit made by TradinX')
  expect(screen.queryByText('Price of the lead not known')).toBeNull()
})

test('a fill of the lead whose price is missing says so', async () => {
  openFeed({ isEntry: true })
  await screen.findByText('Price of the lead not known')
})
