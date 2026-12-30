import type { Page } from '@playwright/test'
import type { Order } from '../fake/server.ts'
import { expect, expectNoSidewaysScroll, test } from './site.ts'

/** Screenshots go here, when it is set. */
const SHOTS = process.env.SHOTS

type Screen = [name: string, path: string, scene: Order['scene'], heading: string]
const SCREENS: Screen[] = [
  ['home', '/', 'firstUse', 'Trade in one account. Copy it to the rest.'],
  ['logged-out', '/overview', 'firstUse', 'You are not logged in'],
  ['overview', '/overview', 'normal', 'Overview'],
  ['overview-problems', '/overview', 'problems', 'Overview'],
  ['overview-empty', '/overview', 'empty', 'Overview'],
  ['overview-error', '/overview', 'error', 'This page could not load'],
  ['detail', '/setups/main', 'normal', 'Index options'],
  ['detail-problems', '/setups/main', 'problems', 'Index options'],
  ['detail-feed', '/setups/main', 'feed', 'Index options'],
  ['detail-removed', '/setups/main', 'removed', 'Index options'],
  ['follower', '/setups/main/followers/dhan', 'normal', 'Dhan 1190'],
  ['edit', '/setups/main/edit?step=4', 'normal', 'Edit Index options'],
  ['setup-lead', '/new-setup', 'normal', 'New setup'],
  ['setup-empty', '/new-setup', 'empty', 'New setup'],
  ['history', '/history', 'normal', 'History'],
  ['history-empty', '/history', 'empty', 'History'],
  ['settings', '/settings', 'normal', 'Settings'],
]

const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${test.info().project.name}.png`, fullPage: true })
}

for (const [name, path, scene, heading] of SCREENS) {
  test(`${name} fits and has names for all it offers`, async ({ page, site }) => {
    await site.order({ scene: scene ?? 'normal' })
    await page.goto(path)
    await expect(page.getByRole('heading', { level: 1, name: heading })).toBeVisible()
    await page.waitForLoadState('networkidle')
    await expectNoSidewaysScroll(page)
    for (const control of await page.locator('button, a, input, select').filter({ visible: true }).all()) await expect(control).toHaveAccessibleName(/\S/)
    await shot(page, name)
  })
}

for (const path of ['/overview', '/history']) {
  test(`every part of a copy can be seen without scrolling sideways on ${path}`, async ({ page, site }) => {
    await site.order({ scene: 'normal' })
    await page.goto(path)
    const width = page.viewportSize()?.width ?? 0
    const row = page.getByRole('row').nth(1)
    for (const text of ['11:42:09', '1190', 'BANKNIFTY 29 Dec 59500 CE', 'Partly copied', '402.95', '+0.45', '0.6s']) {
      const box = await row.getByText(text, { exact: false }).last().boundingBox()
      expect(box, text).not.toBeNull()
      expect((box?.x ?? 0) + (box?.width ?? 0), text).toBeLessThanOrEqual(width)
    }
  })
}

test('loading', async ({ page, site }) => {
  await site.order({ scene: 'slow' })
  await page.goto('/overview')
  await expect(page.getByText('Loading')).toBeAttached()
  await shot(page, 'overview-loading')
  await expect(page.getByRole('heading', { level: 1, name: 'Overview' })).toBeVisible({ timeout: 15_000 })
})

test('the other steps of a new setup, and a question', async ({ page, site }) => {
  await site.order({ scene: 'normal' })
  await page.goto('/new-setup')
  await page.getByRole('radio', { name: /Kotak Neo/ }).check()
  for (const step of ['followers', 'size', 'limits', 'review']) {
    await page.getByRole('button', { name: 'Continue' }).click()
    if (step === 'followers') await page.getByRole('checkbox', { name: /Dhan 5560/ }).check()
    await expectNoSidewaysScroll(page)
    await shot(page, `setup-${step}`)
  }
  await page.goto('/setups/main')
  await page.getByRole('button', { name: 'Turn off Index options' }).click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await shot(page, 'turn-off')
})

test('everything works with the keyboard', async ({ page, site }) => {
  await site.order({ scene: 'normal' })
  await page.goto('/setups/main')
  const off = page.getByRole('button', { name: 'Turn off Index options' })
  await off.focus()
  await page.keyboard.press('Enter')
  const question = page.getByRole('dialog', { name: 'Turn off Index options?' })
  await expect(question.getByRole('button', { name: 'Cancel' })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(question).toHaveCount(0)
  await expect(off).toBeFocused()

  await page.getByRole('link', { name: 'History' }).focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('heading', { level: 1, name: 'History' })).toBeVisible()
  await expect(page.getByRole('main')).toBeFocused()
  await page.goBack()
  await expect(page.getByRole('heading', { level: 1, name: 'Index options' })).toBeVisible()
})
