import { defineConfig } from '@playwright/test';

// Runs against the built site (`npm run build` first), served by e2e/serve-dist.mjs.
export default defineConfig({
  testDir: './e2e',
  reporter: 'list',
  use: { baseURL: 'http://127.0.0.1:4331' },
  webServer: {
    command: 'node e2e/serve-dist.mjs',
    url: 'http://127.0.0.1:4331/',
    reuseExistingServer: !process.env.CI,
  },
});
