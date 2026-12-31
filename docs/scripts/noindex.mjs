// Tells search engines not to index a Cloudflare build, except one of `main`, which is the live site.
// Workers Builds sets WORKERS_CI_BRANCH; without it (a local build) the header is added.
import { writeFileSync } from 'node:fs';

if (process.env.WORKERS_CI_BRANCH !== 'main') {
  writeFileSync(new URL('../dist/_headers', import.meta.url), '/*\n  X-Robots-Tag: noindex\n');
}
