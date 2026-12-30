import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { front } from '../src/front.tsx'
import { publicFiles } from './front.ts'

const shell = readFileSync('index.html', 'utf8')
const files = publicFiles(shell, front(), 'https://site.example')
const page = new DOMParser().parseFromString(files['index.html']!, 'text/html')

test('the front page can be read without running it', () => {
  expect(page.querySelector('h1')?.textContent).toBe('Trade in one account. Copy it to the rest.')
  expect(page.body.textContent).toContain('Free and open source')
  expect(page.querySelector('a[href="https://github.com/Tradinx/tradinx.in"]')).not.toBeNull()
})

test('it says where it is, what it is and how it looks when it is shared', () => {
  expect(page.title).toMatch(/free, open source copy trading/)
  expect(page.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe('https://site.example/')
  expect(page.querySelector('meta[property="og:image"]')?.getAttribute('content')).toBe('https://site.example/share.png')
  const facts = JSON.parse(page.querySelector('script[type="application/ld+json"]')!.textContent!)
  expect(facts['@graph'][0]).toMatchObject({ isAccessibleForFree: true, offers: { price: '0' } })
})

test('questions for search engines are those on the page', () => {
  const facts = JSON.parse(page.querySelector('script[type="application/ld+json"]')!.textContent!)
  const asked = facts['@graph'][2].mainEntity as { name: string; acceptedAnswer: { text: string } }[]
  for (const { name, acceptedAnswer } of asked) {
    expect(page.body.textContent).toContain(name)
    expect(page.body.textContent).toContain(acceptedAnswer.text)
  }
})

test('pages that need a login stay out of search engines and are empty at first', () => {
  const app = new DOMParser().parseFromString(files['app.html']!, 'text/html')
  expect(app.querySelector('meta[name=robots]')?.getAttribute('content')).toBe('noindex')
  expect(app.querySelector('#root')?.childNodes).toHaveLength(0)
  expect(files._redirects).toContain('/setups/* /app 200\n')
  expect(files['robots.txt']).toContain('Sitemap: https://site.example/sitemap.xml')
})

test('a page that is not as expected fails the build', () => {
  expect(() => publicFiles('<html></html>', '', 'https://site.example')).toThrow()
})
