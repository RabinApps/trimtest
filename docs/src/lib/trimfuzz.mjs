// Splits trimfuzz/README.md into the trimfuzz pages, so the docs cannot drift from it.
const intro = 'This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).';

const pages = [
  { id: 'config', title: 'trimfuzz.toml', sections: ['trimfuzz.toml', 'What counts as a failure'], description: 'Configure trimfuzz for a command-line program: inputs, seeds, limits, and what counts as a failure.' },
  { id: 'cargo-fuzz', title: 'Rust fuzz targets', sections: ['Projects with cargo-fuzz targets'], description: 'Run the cargo-fuzz targets that a Rust project already has with trimfuzz: config, options and limits.' },
  { id: 'apis', title: 'APIs', sections: ['APIs'], description: 'Fuzz a REST or GraphQL server with trimfuzz: server errors, broken specs, crashes, hangs, and access between users.' },
  { id: 'databases', title: 'Databases', sections: ['Databases'], description: 'Fuzz the tables, functions, triggers and access rules of a Postgres, Supabase or SQLite schema with trimfuzz.' },
  { id: 'websites', title: 'Websites', sections: ['Websites'], description: 'Let trimfuzz click and type through a website in Chromium, and find errors, broken links, hangs and crashes.' },
  { id: 'android', title: 'Android apps', sections: ['Android apps (experimental)'], description: 'Fuzz native, Flutter, React Native and Expo apps on an Android emulator with trimfuzz. Experimental.' },
  { id: 'ios', title: 'iOS apps', sections: ['iOS apps (experimental)'], description: 'Fuzz native, Flutter, React Native and Expo apps in the iOS simulator with trimfuzz. Experimental.' },
  { id: 'desktop', title: 'Desktop apps', sections: ['Desktop apps (experimental)'], description: 'Fuzz desktop apps on Linux and Windows, including Electron, with trimfuzz. Experimental.' },
  { id: 'limits', title: 'Safety and limits', sections: ['Safety', 'Limits'], description: 'What trimfuzz does to keep a run contained, what it cannot do, and what it does not see.' },
];
// The overview says these in its own words, or they are only for people who change trimfuzz.
const elsewhere = ['Install', 'Use', 'Work on it'];

/** The pages as `{ id, text }`. Throws when the README has a section that no page shows, or the other way round. */
export function trimfuzzPages(readme) {
  const sections = new Map();
  let name;
  let fenced = false;
  for (const line of readme.split(/\r?\n/)) {
    if (line.startsWith('```')) fenced = !fenced;
    if (!fenced && line.startsWith('## ')) {
      name = line.slice(3).trim();
      sections.set(name, []);
    } else if (name) {
      // A page that is one section has its subsections one level up.
      const single = pages.some((p) => p.sections.length === 1 && p.sections[0] === name);
      sections.get(name).push(!fenced && single && line.startsWith('### ') ? line.slice(1) : line);
    }
  }
  const shown = pages.flatMap((p) => p.sections);
  const unknown = [...sections.keys()].filter((s) => !shown.includes(s) && !elsewhere.includes(s));
  const missing = shown.filter((s) => !sections.has(s));
  if (unknown.length) throw new Error(`trimfuzz/README.md has sections that no page shows: ${unknown.join(', ')}. Add them to docs/src/lib/trimfuzz.mjs`);
  if (missing.length) throw new Error(`docs/src/lib/trimfuzz.mjs shows sections that trimfuzz/README.md does not have: ${missing.join(', ')}`);
  return pages.map((p) => {
    const body = p.sections.map((s) => {
      const text = sections.get(s).join('\n').trim();
      if (/\]\((?!https?:)/.test(text)) throw new Error(`"${s}" in trimfuzz/README.md has a relative link, which does not work on the site`);
      return p.sections.length === 1 || s === p.title ? text : `## ${s}\n\n${text}`;
    });
    const head = `---\ntitle: ${JSON.stringify(p.title)}\ndescription: ${JSON.stringify(p.description)}\nhead:\n  - tag: title\n    content: ${JSON.stringify(`${p.title} | trimfuzz`)}\n---\n\n${intro}`;
    return { id: p.id, text: `${head}\n\n${body.join('\n\n')}\n` };
  });
}
