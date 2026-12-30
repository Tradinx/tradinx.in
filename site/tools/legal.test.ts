import { build } from 'vite'
import { expect, test } from 'vitest'
import { legalOf } from './legal.ts'

/** Made up. */
const SETTINGS = {
  VITE_LEGAL_COMPANY: 'Example Traders',
  VITE_LEGAL_CONTACT: 'help@example.com',
  VITE_LEGAL_COURTS: 'Exampletown',
  VITE_LEGAL_SERVER: 'Examplia, at Example Hosting',
}

/** All code of a build with these settings. */
async function built(env: Record<string, string>): Promise<string> {
  const done = await build({
    configFile: false,
    logLevel: 'silent',
    define: { __LEGAL__: JSON.stringify(legalOf(env)) },
    build: { write: false },
  })
  const outputs = [done].flat().flatMap((one) => ('output' in one ? one.output : []))
  return outputs.map((file) => (file.type === 'chunk' ? file.code : '')).join('\n')
}

test('the pages are in the build with all settings, and not a word of them when one is missing', async () => {
  const words = ['Terms of use', 'Data Protection Board', 'aria-label":`Legal`', 'Example Traders']
  const wordsIn = (code: string) => words.filter((word) => code.includes(word))
  expect(wordsIn(await built(SETTINGS))).toEqual(words)
  const { VITE_LEGAL_COURTS: _, ...rest } = SETTINGS
  for (const env of [{}, rest, { ...SETTINGS, VITE_LEGAL_COURTS: ' ' }]) {
    const without = await built(env)
    expect(without.includes('Trade in one account')).toBe(true)
    expect(wordsIn(without)).toEqual([])
  }
})
