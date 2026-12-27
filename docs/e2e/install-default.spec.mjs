import { test, expect } from '@playwright/test';

const UA = {
  windows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36',
  mac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36',
  linux: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36',
  iphone: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1',
};
const PLATFORM = { windows: 'Win32', mac: 'MacIntel', linux: 'Linux x86_64', iphone: 'iPhone' };
const PAGES = ['/', '/start/install/'];

async function open(browser, os, path) {
  const context = await browser.newContext({ userAgent: UA[os] });
  await context.addInitScript((p) => {
    Object.defineProperty(Navigator.prototype, 'platform', { get: () => p });
    Object.defineProperty(Navigator.prototype, 'userAgentData', { get: () => undefined });
  }, PLATFORM[os]);
  const page = await context.newPage();
  await page.goto(path);
  return page;
}

const selected = (page) => page.locator('starlight-tabs [role=tab][aria-selected=true]').first();

for (const path of PAGES) {
  test(`Windows machine defaults to the Windows tab on ${path}`, async ({ browser }) => {
    const page = await open(browser, 'windows', path);
    await expect(selected(page)).toHaveText('Windows');
    await expect(page.getByText('irm https://raw.githubusercontent.com', { exact: false }).first()).toBeVisible();
    await expect(page.getByText('brew install rabinapps/tap/trimtest')).toBeHidden();
  });

  test(`macOS machine defaults to macOS and Linux on ${path}`, async ({ browser }) => {
    const page = await open(browser, 'mac', path);
    await expect(selected(page)).toHaveText('macOS and Linux');
    await expect(page.getByText('brew install rabinapps/tap/trimtest')).toBeVisible();
  });

  test(`Linux machine defaults to macOS and Linux on ${path}`, async ({ browser }) => {
    const page = await open(browser, 'linux', path);
    await expect(selected(page)).toHaveText('macOS and Linux');
  });

  test(`phone keeps the first tab on ${path}`, async ({ browser }) => {
    const page = await open(browser, 'iphone', path);
    await expect(selected(page)).toHaveText('macOS and Linux');
  });
}

test('a stored choice beats detection', async ({ browser }) => {
  const page = await open(browser, 'windows', '/start/install/');
  await page.getByRole('tab', { name: 'npm' }).click();
  await page.goto('/');
  await expect(selected(page)).toHaveText('npm');
});

test('a choice made on a Windows machine is remembered across pages', async ({ browser }) => {
  const page = await open(browser, 'windows', '/');
  await page.getByRole('tab', { name: 'macOS and Linux' }).click();
  await page.goto('/start/install/');
  await expect(selected(page)).toHaveText('macOS and Linux');
});
