import { act, screen } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import type { World } from '../../fake/world.ts'
import { openPage } from '../testing/page.tsx'
import { go } from '../route.tsx'

/** Made up. */
const LEGAL = { company: 'Example Traders', contact: 'help@example.com', courts: 'Exampletown', server: 'Examplia, at Example Hosting' }
const loggedOut = (world: World) => world.set({ isLoggedIn: false })
const withLegal = () => vi.stubGlobal('__LEGAL__', LEGAL)

const PAGES = [
  { path: '/terms', title: 'Terms of use', parts: ['Example Traders', 'The courts of Exampletown', 'Questions: help@example.com', 'stays open until you exit it'] },
  { path: '/privacy', title: 'Privacy', parts: ['Example Traders', 'Our server is in Examplia, at Example Hosting', 'complaints: help@example.com', '30 days after the login', 'Never saved', 'Backups of the database'] },
]

test.each(PAGES)('$path can be read without a login and asks TradinX nothing', ({ path, title, parts }) => {
  withLegal()
  const { world } = openPage(path, 'normal', loggedOut)
  screen.getByRole('heading', { level: 1, name: title })
  const text = screen.getByRole('main').textContent
  for (const part of parts) expect(text).toContain(part)
  expect(document.title).toBe(`${title}, TradinX`)
  expect(world.requests).toEqual([])
})

const LINKED = [{ path: '/', isLoggedIn: false }, { path: '/overview', isLoggedIn: false }, { path: '/settings', isLoggedIn: true }]

test.each(LINKED)('$path leads to both pages', async ({ path, isLoggedIn }) => {
  withLegal()
  const { user } = openPage(path, 'normal', (world) => world.set({ isLoggedIn }))
  expect((await screen.findByRole('link', { name: 'Privacy' })).getAttribute('href')).toBe('/privacy')
  await user.click(screen.getByRole('link', { name: 'Terms' }))
  screen.getByRole('heading', { level: 1, name: 'Terms of use' })
})

test.each(LINKED)('without the settings $path has no such links, and there are no such pages', async ({ path, isLoggedIn }) => {
  openPage(path, 'normal', (world) => world.set({ isLoggedIn }))
  await screen.findAllByRole('heading', { name: /Trade in one account|You are not logged in|^Settings$/ })
  expect(screen.queryByRole('link', { name: /Terms|Privacy/ })).toBeNull()
  act(() => go('/terms'))
  if (isLoggedIn) await screen.findByRole('heading', { name: 'This page is not there' })
  expect(screen.queryByRole('heading', { name: 'Terms of use' })).toBeNull()
})
