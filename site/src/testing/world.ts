import { vi } from 'vitest'
import type { Scene } from '../../fake/scenes.ts'
import { World } from '../../fake/world.ts'

/** The browser gives up a request that is stopped. */
const stopped = (signal?: AbortSignal | null): Promise<never> =>
  new Promise((_, fail) => { signal?.addEventListener('abort', () => fail(new DOMException('Stopped', 'AbortError'))) })

/** Lets the page talk to a made-up API without a server. */
export function startWorld(scene: Scene = 'normal'): World {
  const world = new World(window.location.origin, scene)
  world.settings = { ...world.settings, workMs: 50 }
  vi.stubGlobal('fetch', async (address: string, init: RequestInit = {}) => {
    const url = new URL(address, window.location.origin)
    const method = init.method ?? 'GET'
    // A browser sends the origin by itself with every change.
    const origin = method === 'GET' ? null : window.location.origin
    const body = typeof init.body === 'string' ? JSON.parse(init.body) : null
    if (world.state.isAway) throw new TypeError('Failed to fetch')
    const path = url.pathname.replace(/^\/v1/, '')
    const answer = world.handle({ method, path, query: url.searchParams, body, origin })
    const { status, body: reply, headers } = await Promise.race([answer, stopped(init.signal)])
    return new Response(status === 204 ? null : JSON.stringify(reply), { status, headers: { ...headers } })
  })
  return world
}

/** What the page has asked for, for example `POST /setups/main/off`. */
export const asked = (world: World, method: string): string[] =>
  world.requests.filter((row) => row.method === method).map((row) => `${row.method} ${row.path}`)

/** Another tab in front of the page, or the page again. */
export function hidePage(isHidden: boolean): void {
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(isHidden)
  document.dispatchEvent(new Event('visibilitychange'))
}
