import { test, expect } from '@playwright/test';

const SCREENS = {
  desktop: { width: 1280, height: 800 },
  tablet: { width: 800, height: 1000 },
  phone: { width: 390, height: 844 },
  'small phone': { width: 320, height: 640 },
};
const LINKS = [
  { name: 'Docs', path: '/start/quick-start/' },
  { name: 'Blog', path: '/blog/' },
];

for (const [screen, viewport] of Object.entries(SCREENS)) {
  for (const { name, path } of LINKS) {
    test(`the home page header links to ${name} on a ${screen}`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await page.goto('/');
      // Role queries skip hidden elements, so this also proves that only one copy of the link shows.
      const link = page.locator('header').getByRole('link', { name, exact: true });
      await expect(link).toHaveCount(1);
      await expect(link).toBeInViewport({ ratio: 1 });
      await link.click();
      await expect(page).toHaveURL(path);
    });
  }
}

test('a docs page on a phone keeps the links in its menu, not the header', async ({ page }) => {
  await page.setViewportSize(SCREENS.phone);
  await page.goto('/start/quick-start/');
  await expect(page.locator('header').getByRole('link', { name: 'Docs', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Menu' }).click();
  for (const { name } of LINKS) {
    await expect(page.locator('.mobile-preferences').getByRole('link', { name, exact: true })).toBeVisible();
  }
});
