/** The made-up API over HTTP, for `npm run dev` and for the tests in a browser. */

import { readFile } from 'node:fs/promises'
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { headersOf } from '../tools/headers.ts'
import { firstUse, type Scene, SCENES } from './scenes.ts'
import { type Settings, World } from './world.ts'

type Handler = (request: IncomingMessage, response: ServerResponse, next: () => void) => void
/** What a test asks of its world with `POST /fake`. */
export type Order = { scene?: Scene | 'firstUse'; isAway?: boolean; playFill?: boolean; settings?: Partial<Settings> }

const LONGEST_BODY = 64 * 1024

async function bodyOf(request: IncomingMessage): Promise<unknown> {
  let text = ''
  for await (const part of request) {
    text += part
    if (text.length > LONGEST_BODY) throw new Error('This body is too long')
  }
  return text ? JSON.parse(text) : null
}

/** Tests that run side by side have a world each, told apart by a cookie. */
const worldName = (request: IncomingMessage): string => /(?:^|; )world=([\w-]+)/.exec(request.headers.cookie ?? '')?.[1] ?? 'dev'

/** Stands in for the page of Cirrus on which the user allows TradinX. */
const approval = (next: string): string => `<!doctype html><html lang="en"><title>Made-up Cirrus</title>
<h1>Allow TradinX to use your account?</h1><p>This page stands in for the one of Cirrus.</p>
<p><a href="/auth/callback?next=${encodeURIComponent(next)}">Allow</a> <a href="/?login=refused">Cancel</a></p></html>`

function obey(world: World, order: Order): void {
  if (order.scene === 'firstUse') world.set(firstUse(world.today))
  else if (order.scene) world.show(order.scene)
  if (order.isAway !== undefined) world.set({ isAway: order.isAway })
  if (order.settings) world.settings = { ...world.settings, ...order.settings }
  if (order.playFill) world.playFill()
}

export function fakeApi(): Handler {
  const worlds = new Map<string, World>()
  const answer = async (request: IncomingMessage, response: ServerResponse, next: () => void): Promise<void> => {
    const site = `http://${request.headers.host}`
    const url = new URL(request.url ?? '/', site)
    const name = worldName(request)
    const world = worlds.get(name) ?? new World(site)
    worlds.set(name, world)
    const goTo = (to: string) => response.writeHead(303, { location: to }).end()

    if (url.pathname === '/fake') {
      const scene = SCENES.find((row) => row === url.searchParams.get('scene'))
      obey(world, request.method === 'POST' ? (await bodyOf(request)) as Order : scene ? { scene } : {})
      return void goTo('/overview')
    }
    if (url.pathname === '/auth/start') {
      return void response.writeHead(200, { 'content-type': 'text/html' }).end(approval(url.searchParams.get('next') ?? '/'))
    }
    if (url.pathname === '/auth/callback') {
      world.set({ isLoggedIn: true })
      return void goTo(new URL(url.searchParams.get('next') ?? '/', site).pathname)
    }
    if (!/^\/(v1|auth)\//.test(url.pathname)) return next()
    if (world.state.isAway) return void request.socket.destroy()
    const { status, body, headers } = await world.handle({
      method: request.method ?? 'GET', path: url.pathname.replace(/^\/v1/, ''), query: url.searchParams,
      body: await bodyOf(request), origin: request.headers.origin ?? null,
    })
    response.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store', ...headers })
    response.end(status === 204 ? undefined : JSON.stringify(body))
  }
  return (request, response, next) => {
    answer(request, response, next).catch((error: unknown) => {
      console.error(error)
      if (!response.headersSent) response.writeHead(500)
      response.end()
    })
  }
}

const TYPES: Record<string, string> = {
  '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.txt': 'text/plain',
}

/** The built site with the headers of `_headers`, as its host serves it. */
async function serveFile(folder: string, request: IncomingMessage, response: ServerResponse): Promise<void> {
  const { pathname } = new URL(request.url ?? '/', 'http://site')
  const rules = await readFile(join(folder, '_headers'), 'utf8')
  const file = normalize(pathname)
  const isFile = extname(file) !== ''
  const content = await readFile(join(folder, isFile ? file : 'index.html')).catch(() => null)
  if (content === null) return void response.writeHead(404).end()
  response.writeHead(200, { 'content-type': TYPES[isFile ? extname(file) : '.html'] ?? 'application/octet-stream', ...headersOf(rules, pathname) })
  response.end(content)
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const port = Number(process.env.PORT ?? 0)
  const folder = fileURLToPath(new URL('../dist', import.meta.url))
  const api = fakeApi()
  const server = createServer((request, response) => api(request, response, () => void serveFile(folder, request, response)))
  server.listen(port, '127.0.0.1', () => {
    console.log(`The made-up TradinX is at http://127.0.0.1:${(server.address() as AddressInfo).port}/`)
  })
}
