import { defineConfig } from '@playwright/test'

const PORT = Number(process.env.PORT ?? 4793)

export default defineConfig({
  testDir: 'e2e',
  fullyParallel: true,
  workers: 3,
  forbidOnly: Boolean(process.env.CI),
  reporter: 'list',
  use: {
    baseURL: `http://127.0.0.1:${PORT}`,
    video: process.env.RECORD ? { mode: 'on' } : 'retain-on-failure',
  },
  projects: [
    { name: '1280', use: { viewport: { width: 1280, height: 900 } } },
    { name: '390', use: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } },
  ],
  webServer: {
    command: 'node fake/server.ts',
    env: { PORT: String(PORT) },
    url: `http://127.0.0.1:${PORT}/icon.svg`,
    reuseExistingServer: false,
  },
})
