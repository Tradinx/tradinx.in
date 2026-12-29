import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    environment: 'jsdom',
    setupFiles: ['src/testing/setup.ts'],
    restoreMocks: true,
    coverage: { include: ['src/**'], exclude: ['src/testing/**', 'src/main.tsx', 'src/**/*.test.*'] },
    include: ['src/**/*.test.{ts,tsx}', 'fake/**/*.test.ts', 'tools/**/*.test.ts'],
  },
})
