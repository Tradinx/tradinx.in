import { defineConfig } from '@playwright/test'

const width = Number(process.env.WIDTH ?? 1280)

/** The site and the real service. `crates/service/tests/pages.rs` starts both and says where they are. */
export default defineConfig({
  testDir: 'e2e-service',
  outputDir: `test-results/service-${width}`,
  workers: 1,
  timeout: 300_000,
  // The service copies in real time, and Cirrus may be asked first.
  expect: { timeout: 60_000 },
  forbidOnly: Boolean(process.env.CI),
  reporter: 'list',
  use: {
    baseURL: process.env.TRADINX ?? '',
    actionTimeout: 15_000,
    video: process.env.RECORD ? { mode: 'on' } : 'retain-on-failure',
    viewport: { width, height: 900 },
  },
})
