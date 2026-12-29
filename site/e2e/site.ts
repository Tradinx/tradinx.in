import { randomUUID } from 'node:crypto'
import { test as base, expect, type Page } from '@playwright/test'
import type { Order } from '../fake/server.ts'

export { expect }

type Site = {
  /** Changes the made-up API of this test only. */
  order: (order: Order) => Promise<void>
}

/** A world of its own for each test. It fails when the page breaks one of its own rules or asks another host. */
export const test = base.extend<{ site: Site }>({
  site: async ({ page, context, baseURL }, use) => {
    const own = baseURL ?? ''
    const wrongs: string[] = []
    page.on('pageerror', (error) => wrongs.push(error.message))
    page.on('console', (line) => {
      if (/Content Security Policy|Warning:/.test(line.text())) wrongs.push(line.text())
    })
    page.on('request', (request) => {
      if (!request.url().startsWith(own)) wrongs.push(`asked another host: ${request.url()}`)
    })
    await context.addCookies([{ name: 'world', value: randomUUID(), url: own }])
    await use({
      order: async (order) => {
        await context.request.post('/fake', { data: order, maxRedirects: 0 })
      },
    })
    expect(wrongs).toEqual([])
  },
})

export async function expectNoSidewaysScroll(page: Page): Promise<void> {
  const widths = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth])
  expect(widths[0]).toBeLessThanOrEqual(widths[1] ?? 0)
}
