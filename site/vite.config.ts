import { copyFile, readFile, writeFile } from 'node:fs/promises'
import { createServer, loadEnv, type Plugin } from 'vite'
import { defineConfig } from 'vitest/config'
import { fakeApi } from './fake/server.ts'
import { publicFiles } from './tools/front.ts'
import { allowApi } from './tools/headers.ts'
import { legalOf } from './tools/legal.ts'

/** Not `assets` itself: browsers can have kept a 404 from there for a year. */
const FILES = 'assets/site'
const FONT_LICENCE = 'node_modules/@fontsource-variable/onest/LICENSE'

async function frontPage(define: Record<string, string>): Promise<string> {
  const server = await createServer({ configFile: false, mode: 'production', define, appType: 'custom', logLevel: 'error', server: { middlewareMode: true, ws: false } })
  try {
    return (await server.ssrLoadModule('/src/front.tsx')).front()
  } finally {
    await server.close()
  }
}

/** What the build adds beside the page: the headers for this API, and the licence that goes with the font. */
const finish = (apiUrl: string, siteUrl: string, define: Record<string, string>): Plugin => ({
  name: 'tradinx-finish',
  apply: 'build',
  async closeBundle() {
    const headers = 'dist/_headers'
    await writeFile(headers, allowApi(await readFile(headers, 'utf8'), apiUrl))
    await copyFile(FONT_LICENCE, `dist/${FILES}/onest-licence.txt`)
    if (siteUrl === '') return
    const files = publicFiles(await readFile('dist/index.html', 'utf8'), await frontPage(define), siteUrl)
    for (const [name, text] of Object.entries(files)) await writeFile(`dist/${name}`, text)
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
  const define = { __LEGAL__: JSON.stringify(legalOf(env)) }
  return {
    plugins: [finish(apiUrl, env.VITE_SITE_URL ?? '', define), ...(apiUrl === '' && mode !== 'test' ? [madeUp] : [])],
    define,
    build: { assetsDir: FILES, assetsInlineLimit: 0, modulePreload: { polyfill: false } },
    test: {
      environment: 'jsdom',
      setupFiles: ['src/testing/setup.ts'],
      restoreMocks: true,
      include: ['src/**/*.test.{ts,tsx}', 'fake/**/*.test.ts', 'tools/**/*.test.ts'],
      coverage: { include: ['src/**'], exclude: ['src/testing/**', 'src/main.tsx', 'src/**/*.test.*'] },
    },
  }
})
