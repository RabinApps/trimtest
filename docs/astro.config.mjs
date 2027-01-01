import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

import { site } from './llms-meta.mjs';
import { defaultInstallTab } from './src/lib/install-default.mjs';

// Seeds the install tabs' remembered choice from the visitor's OS, unless they already picked a tab. Starlight's
// restore script (in the page body) then opens that tab. Runs in <head>, before the tabs render.
const seedInstallTab = `try { const k = 'starlight-synced-tabs__install'; if (!localStorage.getItem(k)) { const t = (${defaultInstallTab.toString()})((navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform, navigator.userAgent, navigator.maxTouchPoints); if (t) localStorage.setItem(k, t); } } catch (e) {}`;

export default defineConfig({
  site,
  integrations: [
    starlight({
      title: 'trimtest',
      description: 'Run only the tests affected by a change: Python, JS/TS, Rust, Go, Java/Kotlin, Swift, Dart, Zig, Ruby, PHP, .NET, C/C++, Elixir, SQL and shell scripts.',
      logo: undefined,
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/RabinApps/trimtest' }],
      editLink: { baseUrl: 'https://github.com/RabinApps/trimtest/edit/main/docs/' },
      lastUpdated: true,
      customCss: ['./src/styles/tabs.css'],
      routeMiddleware: './src/routeData.ts',
      components: {
        SocialIcons: './src/components/SocialIcons.astro',
        SiteTitle: './src/components/SiteTitle.astro',
        Hero: './src/components/Hero.astro',
      },
      head: [
        // Point agents at the plain-markdown index and at each page's .md twin (see src/pages/[...slug].md.ts).
        { tag: 'link', attrs: { rel: 'alternate', type: 'text/plain', href: `${site}/llms.txt`, title: 'llms.txt' } },
        { tag: 'meta', attrs: { property: 'og:image', content: `${site}/og.png` } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: 'trimtest: run only the tests a code change can reach' } },
        { tag: 'meta', attrs: { name: 'twitter:image', content: `${site}/og.png` } },
        { tag: 'link', attrs: { rel: 'apple-touch-icon', href: '/apple-touch-icon.png' } },
        { tag: 'script', content: seedInstallTab },
        // The install tabs remember the channel a visitor picked; scroll that tab into view in the row.
        {
          tag: 'script',
          content:
            "addEventListener('load', () => document.querySelectorAll('starlight-tabs [role=tab][aria-selected=true]').forEach((tab) => { const row = tab.closest('.tablist-wrapper'); if (row) row.scrollLeft = Math.max(0, tab.offsetLeft - 24); }));",
        },
      ],
      sidebar: [
        { label: 'Start', items: ['start/quick-start', 'start/install', 'start/install-channels'] },
        { label: 'Concepts', items: ['concepts/why-tests', 'concepts/how-it-works', 'concepts/how-languages-are-traced', 'concepts/tiers', 'concepts/safety-rules', 'concepts/function-level'] },
        { label: 'Languages', items: ['languages/python', 'languages/javascript', 'languages/rust', 'languages/jvm', 'languages/cpp', 'languages/meson', 'languages/sql', 'languages/shell', 'languages/others'] },
        { label: 'Guides', items: ['guides/github-actions', 'guides/shared-baseline-cache', 'guides/sharding', 'guides/monorepos', 'guides/timeouts', 'guides/verify', 'guides/flaky-tests','guides/windows', 'guides/editor-integration', 'guides/troubleshooting'] },
        { label: 'Reference', items: ['reference/cli', 'reference/config', 'reference/exit-codes', 'reference/json-output', 'reference/support-matrix'] },
        { label: 'trimfuzz', items: ['trimfuzz/overview', 'trimfuzz/config', 'trimfuzz/cargo-fuzz', 'trimfuzz/apis', 'trimfuzz/databases', 'trimfuzz/websites', 'trimfuzz/android', 'trimfuzz/ios', 'trimfuzz/desktop', 'trimfuzz/limits'] },
        { label: 'For AI agents', items: ['agents/for-ai-agents'] },
        { label: 'Trust', items: ['trust/soundness', 'trust/limits', 'trust/benchmarks', 'trust/changelog'] },
        { label: 'Compare', items: ['compare/test-impact-analysis', 'compare/pytest', 'compare/jest-vitest', 'compare/monorepo-tools'] },
        { label: 'Project', items: ['project/support', { label: 'Blog', link: '/blog/' }] },
      ],
    }),
  ],
});
