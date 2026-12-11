// Release time: folds the "Unreleased" entries and the changelog.d fragments into one version section.
export function assemble(changelog, fragments, version, date) {
  const [head, ...sections] = changelog.split(/^(?=## )/m);
  if (sections.some((s) => s.startsWith(`## ${version} `))) throw new Error(`${version} is already in CHANGELOG.md`);
  const unreleased = sections.find((s) => /^## Unreleased\s*$/m.test(s.split('\n')[0]));
  const entries = [unreleased?.slice(unreleased.indexOf('\n') + 1) ?? '', ...fragments]
    .map((e) => e.trim())
    .filter(Boolean);
  if (!entries.length) throw new Error('nothing to release');
  const stray = entries.find((e) => !e.startsWith('- '));
  if (stray) throw new Error(`a changelog entry must start with "- ": ${stray.split('\n')[0]}`);
  const released = sections.filter((s) => s !== unreleased);
  return `${head}## ${version} - ${date}\n\n${entries.join('\n')}\n${released.length ? `\n${released.join('')}` : ''}`;
}
