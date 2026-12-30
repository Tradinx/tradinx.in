import { expect, test } from 'vitest'
import worker from './worker.ts'

/** Cloudflare asks this only when no file has the address. */
const answerTo = async (path: string, method = 'GET') => {
  const asked: string[] = []
  const files = { fetch: async (request: Request) => {
    asked.push(`${request.method} ${new URL(request.url).pathname}`)
    return new Response('the page')
  } }
  const answer = await worker.fetch(new Request(`https://site.example${path}`, { method }), { ASSETS: files })
  return { status: answer.status, text: await answer.text(), headers: answer.headers, asked }
}

test('an address of the site gets its one page', async () => {
  for (const path of ['/overview', '/setups/s1?start=failed', '/assets-of-mine']) {
    expect(await answerTo(path)).toMatchObject({ status: 200, text: 'the page', asked: ['GET /'] })
  }
})

test('a file of an old build is not there, and nobody keeps that', async () => {
  const { status, text, headers, asked } = await answerTo('/assets/index-old.js')
  expect({ status, text, asked }).toEqual({ status: 404, text: 'Not found', asked: [] })
  expect(headers.get('cache-control')).toBe('no-store')
  expect(headers.get('content-type')).toMatch(/^text\/plain/)
})
