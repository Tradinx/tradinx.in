import { expect, type Page, test } from '@playwright/test'

/** What the user does in the app of the broker. */
const broker = async (page: Page, what: string): Promise<void> => {
  const answer = await page.request.post(`${process.env.BROKER}/${what}`)
  expect(answer.ok()).toBe(true)
}
const held = async (page: Page): Promise<string> => (await page.request.get(`${process.env.BROKER}/held`)).text()

/** Nothing is wider than the window, which can be that of a phone. */
const fits = async (page: Page): Promise<void> => {
  const over = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  expect(over).toBeLessThanOrEqual(0)
}

/** The price of a copy, and how long after the lead it was there. */
const COPIED = /^\d+\.\d\d, \d+\.\ds$/

test('from the login to the end of the connection', async ({ page }) => {
  const wrongs: string[] = []
  page.on('pageerror', (error) => wrongs.push(error.message))
  page.on('console', (line) => {
    if (/Content Security Policy|Warning:/.test(line.text())) wrongs.push(line.text())
  })
  const asked: string[] = []
  page.on('request', (request) => {
    if (request.method() === 'POST') asked.push(new URL(request.url()).pathname)
  })
  const feed = page.getByRole('log', { name: 'Live feed' })
  const follower = page.getByRole('article').filter({ hasText: 'Dhan 1190' })
  const alerts = page.getByRole('region', { name: 'Alerts' })

  await test.step('log in', async () => {
    await page.goto('/')
    await page.getByRole('link', { name: 'Login with Cirrus' }).first().click()
    await page.getByRole('link', { name: 'Allow' }).click()
    await expect(page).toHaveURL(/\/overview$/)
  })

  await test.step('make a setup and turn it on', async () => {
    await page.getByRole('link', { name: 'Make a setup' }).click()
    await page.getByRole('radio', { name: /Zerodha 4821/ }).check()
    await page.getByRole('button', { name: 'Continue' }).click()
    await page.getByRole('checkbox', { name: /Dhan 1190/ }).check()
    await page.getByRole('button', { name: 'Continue' }).click()
    await page.getByRole('group', { name: /Dhan 1190/ }).getByLabel('Times the lead').fill('2')
    await page.getByRole('button', { name: 'Continue' }).click()
    await expect(page.getByText(/at least one price step/)).toBeVisible()
    await page.getByRole('button', { name: 'Continue' }).click()
    await expect(page.getByText('This places real orders.')).toBeVisible()
    await page.getByLabel('Name').fill('Index options')
    await page.getByRole('button', { name: 'Turn on copying' }).click()
    await expect(page.getByText('Turning on.', { exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Pause Index options' })).toBeVisible()
  })

  await test.step('a buy and a sell are copied and shown', async () => {
    await broker(page, 'trade/buy')
    await expect(feed.getByText(COPIED)).toHaveCount(1)
    await expect(feed.getByText('Buy 1 lot')).toBeVisible()
    await expect(feed.getByText(/NIFTY TEST 26200 CE/).first()).toBeVisible()
    await expect(follower.getByText('2 lots')).toBeVisible()
    await fits(page)
    expect(await held(page)).toBe('130')
    await broker(page, 'trade/sell')
    await expect(feed.getByText(COPIED)).toHaveCount(2)
    await expect(feed.getByText('Sell 1 lot')).toBeVisible()
    expect(await held(page)).toBe('0')
  })

  await test.step('an exit fails, and "Exit now" closes it', async () => {
    await broker(page, 'trade/buy')
    await expect.poll(() => held(page)).toBe('130')
    await broker(page, 'refuse')
    await broker(page, 'trade/sell')
    await expect(alerts.getByRole('heading', { name: 'Copied units are still open' })).toBeVisible()
    expect(await held(page)).toBe('130')
    await fits(page)
    await broker(page, 'accept')
    await alerts.getByRole('button', { name: 'Exit now' }).click()
    await page.getByRole('dialog', { name: 'Exit now?' }).getByRole('button', { name: 'Exit now' }).click()
    await expect.poll(() => held(page)).toBe('0')
    await expect(alerts.getByRole('heading', { name: 'Copied units are still open' })).toHaveCount(0)
  })

  await test.step('a double click pauses once', async () => {
    asked.length = 0
    await page.getByRole('button', { name: 'Pause Dhan 1190' }).dblclick()
    await expect(page.getByRole('button', { name: 'Resume Dhan 1190' })).toBeEnabled()
    await page.getByRole('button', { name: 'Pause Index options' }).dblclick()
    await expect(page.getByRole('button', { name: 'Resume Index options' })).toBeEnabled()
    expect(asked.map((path) => path.split('/').at(-1))).toEqual(['pause', 'pause'])
  })

  await test.step('turn off', async () => {
    await page.getByRole('button', { name: 'Turn off Index options' }).click()
    const question = page.getByRole('dialog', { name: 'Turn off Index options?' })
    await question.getByRole('button', { name: 'Turn off' }).click()
    await expect(page.getByRole('button', { name: 'Turn on Index options' })).toBeVisible()
  })

  await test.step('disconnect names what stays open, also after the login is gone', async () => {
    await page.getByRole('button', { name: 'Turn on Index options' }).click()
    await expect(page.getByRole('button', { name: 'Pause Index options' })).toBeVisible()
    await page.getByRole('button', { name: 'Resume Dhan 1190' }).click()
    await expect(page.getByRole('button', { name: 'Pause Dhan 1190' })).toBeEnabled()
    await broker(page, 'trade/buy')
    await expect.poll(() => held(page)).toBe('130')
    await page.goto('/settings')
    await expect(page.getByText('Dhan 1190')).toBeVisible()
    await page.getByRole('button', { name: 'Disconnect from Cirrus' }).click()
    const question = page.getByRole('dialog', { name: 'Disconnect from Cirrus?' })
    await expect(question.getByText(/2 lots/)).toBeVisible()
    await question.getByRole('button', { name: 'Disconnect' }).click()
    await expect(page.getByRole('heading', { name: 'TradinX is disconnected from Cirrus' })).toBeVisible()
    await expect(page.getByRole('listitem')).toHaveText(/2 lots of NIFTY TEST 26200 CE in Dhan 1190/)
    await fits(page)
    await page.getByRole('button', { name: 'I have read this' }).click()
    expect(await held(page)).toBe('130')
    await expect(page.getByRole('link', { name: 'Login with Cirrus' }).first()).toBeVisible()
    await page.goto('/overview')
    await expect(page.getByText('You are not logged in')).toBeVisible()
  })

  expect(wrongs).toEqual([])
})
