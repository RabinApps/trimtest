// Shared by astro.config.mjs (the llms-full/small generators) and src/pages/llms.txt.ts (the index).
export const site = 'https://trimtest.dev';
export const projectName = 'trimtest';
export const description =
  "trimtest is a Rust CLI that runs only the tests a code change can reach. It builds a dependency graph per language (and, optionally, per-test coverage recordings), selects the affected tests, and runs them with each project's native runner.";
export const details = [
  'Notes for agents:',
  '',
  '- Selection is conservative: when trimtest cannot trace a change it runs the whole suite instead of guessing.',
  '- Exit codes: 0 passed or nothing selected, 1 a test failed, 2 trimtest itself failed, 3 selection is uncertain (run the full suite).',
  '- In pull requests use `trimtest run --base <base commit of the run>` (not the base branch, which moves); it needs no recorded map. Keep a scheduled full run as a safety net.',
  '- A green subset is not a green suite: run `trimtest run --full` (or rely on the scheduled full run) before calling work finished.',
  '- Every page is also available as plain markdown by appending `.md` to its URL.',
  `- The trimtest.toml JSON Schema is at ${site}/schema/trimtest.schema.json.`,
].join('\n');
// Section order and titles for the llms.txt index (page ids are the content slugs).
export const sections = [
  ['Start', ['start/quick-start', 'start/install', 'start/install-channels']],
  ['For AI agents', ['agents/for-ai-agents']],
  ['Concepts', ['concepts/why-tests', 'concepts/how-it-works', 'concepts/how-languages-are-traced', 'concepts/tiers', 'concepts/safety-rules', 'concepts/function-level']],
  ['Languages', ['languages/python', 'languages/javascript', 'languages/rust', 'languages/jvm', 'languages/cpp', 'languages/meson', 'languages/sql', 'languages/shell', 'languages/others']],
  ['Guides', ['guides/github-actions', 'guides/sharding', 'guides/monorepos', 'guides/shared-baseline-cache', 'guides/flaky-tests', 'guides/verify', 'guides/editor-integration', 'guides/timeouts', 'guides/windows', 'guides/troubleshooting']],
  ['Reference', ['reference/cli', 'reference/config', 'reference/exit-codes', 'reference/json-output', 'reference/support-matrix']],
  ['trimfuzz', ['trimfuzz/overview', 'trimfuzz/config', 'trimfuzz/cargo-fuzz', 'trimfuzz/apis', 'trimfuzz/databases', 'trimfuzz/websites', 'trimfuzz/android', 'trimfuzz/ios', 'trimfuzz/desktop', 'trimfuzz/limits']],
  ['Compare', ['compare/test-impact-analysis', 'compare/pytest', 'compare/jest-vitest', 'compare/monorepo-tools', 'compare/launchable', 'compare/develocity', 'compare/datadog-tia']],
  ['Trust', ['trust/soundness', 'trust/limits', 'trust/benchmarks', 'trust/changelog']],
  ['Blog', ['blog', 'blog/design-for-selective-tests', 'blog/first-release']],
  ['Project', ['project/support']],
];
