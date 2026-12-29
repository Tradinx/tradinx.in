import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { allowApi, headersOf } from './headers.ts'

const file = readFileSync('public/_headers', 'utf8')

test('the page may load nothing from other hosts and nothing that is written into it', () => {
  const policy = headersOf(file, '/overview')['Content-Security-Policy']
  expect(policy).toContain("default-src 'none'")
  expect(policy).toContain("frame-ancestors 'none'")
  expect(policy).not.toMatch(/unsafe|https?:|\*|data:/)
})

test('with the API on another host, only that host may be asked', () => {
  const policy = headersOf(allowApi(file, 'https://api.example/v1'), '/')['Content-Security-Policy']
  expect(policy).toContain("connect-src 'self' https://api.example;")
  expect(allowApi(file, '')).toBe(file)
})

test('a build that cannot allow the API fails', () => {
  expect(() => allowApi('/*\n  X: y\n', 'https://api.example')).toThrow()
})

test('only files with a hash in their name are kept for long', () => {
  expect(headersOf(file, '/assets/index-1.js')['Cache-Control']).toContain('immutable')
  expect(headersOf(file, '/index.html')['Cache-Control']).toBeUndefined()
})
