// Generates reference/cli.md from the binary's own --help, and public/schema/trimtest.schema.json from
// `trimtest schema`, so neither can drift from the binary.
import { execFileSync } from 'node:child_process';
import { existsSync, statSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '../..');
const candidates = [process.env.TRIMTEST_BIN, resolve(repo, 'target/release/trimtest'), resolve(repo, 'target/debug/trimtest')].filter(Boolean);
// An explicit TRIMTEST_BIN wins; otherwise take the most recently built binary, so a stale release build
// can never produce an out-of-date page.
const bin = process.env.TRIMTEST_BIN && existsSync(process.env.TRIMTEST_BIN)
  ? process.env.TRIMTEST_BIN
  : candidates.filter((p) => existsSync(p)).sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
if (!bin) {
  console.error('trimtest binary not found; run `cargo build -p trimtest` or set TRIMTEST_BIN');
  process.exit(1);
}
const help = (...args) => execFileSync(bin, [...args, '--help'], { encoding: 'utf8', env: { ...process.env, NO_COLOR: '1', COLUMNS: '100' } }).trimEnd();

const top = help();
const commands = [...top.matchAll(/^  ([a-z][a-z-]*)\s{2,}/gm)].map((m) => m[1]).filter((c) => c !== 'help');

let md = `---
title: CLI reference
description: Every trimtest command and flag, generated from the binary's own --help output.
---

This page is generated from \`trimtest --help\` (version ${execFileSync(bin, ['--version'], { encoding: 'utf8' }).trim().replace(/^trimtest /, '')}).
See also [exit codes](/reference/exit-codes/) and [\`trimtest.toml\`](/reference/config/).

## trimtest

\`\`\`text
${top}
\`\`\`
`;
for (const c of commands) {
  const h = help(c);
  md += `\n## trimtest ${c}\n\n\`\`\`text\n${h}\n\`\`\`\n`;
  // A command that has subcommands (`cache save`, ...) gets a section per subcommand, so its flags are listed too.
  const subs = h.includes('Commands:') ? [...h.split('Commands:')[1].split('\n\n')[0].matchAll(/^  ([a-z][a-z-]*)\s{2,}/gm)].map((m) => m[1]).filter((s) => s !== 'help') : [];
  for (const s of subs) {
    md += `\n## trimtest ${c} ${s}\n\n\`\`\`text\n${help(c, s)}\n\`\`\`\n`;
  }
}
const file = resolve(here, '../src/content/docs/reference/cli.md');
mkdirSync(dirname(file), { recursive: true });
writeFileSync(file, md);
console.log(`generated reference/cli.md from ${bin} (${commands.length} commands)`);

// The JSON Schema of trimtest.toml, straight from the config types.
const schema = JSON.parse(execFileSync(bin, ['schema'], { encoding: 'utf8' }));
schema.$id = 'https://trimtest.dev/schema/trimtest.schema.json';
const schemaFile = resolve(here, '../public/schema/trimtest.schema.json');
mkdirSync(dirname(schemaFile), { recursive: true });
writeFileSync(schemaFile, JSON.stringify(schema, null, 2) + '\n');
console.log('generated public/schema/trimtest.schema.json');
