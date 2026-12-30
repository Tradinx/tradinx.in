/** Cloudflare serves the files of `dist/` itself and asks this only when there is none with the address. */

type Env = { ASSETS: { fetch: (request: Request) => Promise<Response> } }

const FILES = '/assets/'

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const { pathname } = new URL(request.url)
    if (!pathname.startsWith(FILES)) return env.ASSETS.fetch(new Request(new URL('/', request.url), request))
    // Never the page in its place: it would be kept for a year as that file.
    return new Response('Not found', {
      status: 404,
      headers: { 'cache-control': 'no-store', 'content-type': 'text/plain; charset=utf-8', 'x-content-type-options': 'nosniff' },
    })
  },
}
