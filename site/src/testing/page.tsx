import { act, render, screen, within } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import type { Scene } from '../../fake/scenes.ts'
import type { World } from '../../fake/world.ts'
import { App } from '../App.tsx'
import { startWorld } from './world.ts'

export type Opened = { world: World; user: UserEvent }

/** Opens an address of the site as a browser would. */
export function openPage(path: string, scene: Scene = 'normal', prepare: (world: World) => void = () => undefined): Opened {
  const world = startWorld(scene)
  prepare(world)
  window.history.replaceState(null, '', path)
  render(<App />)
  return { world, user: userEvent.setup() }
}

/** Another address in the open page, as with a link. */
export const button = (name: string | RegExp) => screen.findByRole('button', { name })
export const press = async (user: UserEvent, name: string | RegExp) => user.click(await button(name))

export const dialog = async (name: string | RegExp) => within(await screen.findByRole('dialog', { name }))
export const noDialog = () => screen.queryByRole('dialog') === null

/** The browser's back button. */
export const goBack = () =>
  act(async () => {
    window.history.back()
    await new Promise((done) => window.addEventListener('popstate', done, { once: true }))
  })
