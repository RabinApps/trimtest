// Tells search engines not to index a preview build. Only `npm run build:preview` runs it, so the live site is unaffected.
import { writeFileSync } from 'node:fs';

writeFileSync(new URL('../dist/_headers', import.meta.url), '/*\n  X-Robots-Tag: noindex\n');
