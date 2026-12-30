import { copyFile, readFile, writeFile } from 'node:fs/promises'
import { loadEnv, type Plugin } from 'vite'
import { defineConfig } from 'vitest/config'
import { fakeApi } from './fake/server.ts'
import { allowApi } from './tools/headers.ts'
import { legalOf } from './tools/legal.ts'

const FONT_LICENCE = 'node_modules/@fontsource-variable/onest/LICENSE'

/** What the build adds beside the page: the headers for this API, and the licence that goes with the font. */
const finish = (apiUrl: string): Plugin => ({
  name: 'tradinx-finish',
  apply: 'build',
  async closeBundle() {
    const headers = 'dist/_headers'
    await writeFile(headers, allowApi(await readFile(headers, 'utf8'), apiUrl))
    await copyFile(FONT_LICENCE, 'dist/assets/onest-licence.txt')
  },
})

/** `npm run dev` without an API talks to the made-up one. */
const madeUp: Plugin = {
  name: 'tradinx-made-up-api',
  apply: 'serve',
  configureServer(server) {
    server.middlewares.use(fakeApi())
  },
}

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', 'VITE_')
  const apiUrl = env.VITE_API_URL ?? ''
  return {
    plugins: [finish(apiUrl), ...(apiUrl === '' && mode !== 'test' ? [madeUp] : [])],
    define: { __LEGAL__: JSON.stringify(legalOf(env)) },
    build: { assetsInlineLimit: 0, modulePreload: { polyfill: false } },
    test: {
      environment: 'jsdom',
      setupFiles: ['src/testing/setup.ts'],
      restoreMocks: true,
      include: ['src/**/*.test.{ts,tsx}', 'fake/**/*.test.ts', 'tools/**/*.test.ts'],
      coverage: { include: ['src/**'], exclude: ['src/testing/**', 'src/main.tsx', 'src/**/*.test.*'] },
    },
  }
})
