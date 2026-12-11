// Every page concatenated as markdown, in the same order as llms.txt, for agents that want one file.
import type { APIRoute } from 'astro';
import { getCollection } from 'astro:content';
// @ts-ignore: plain .mjs, so `node --test` runs it without a build
import { plainMarkdown } from '../lib/plain-markdown.mjs';
import { site, projectName, description, details, sections } from '../../llms-meta.mjs';

export const GET: APIRoute = async () => {
  const docs = new Map((await getCollection('docs')).map((e) => [e.id, e]));
  let out = `# ${projectName}\n\n> ${description}\n\n${details}\n`;
  for (const [, ids] of sections as [string, string[]][]) {
    for (const id of ids) {
      const e = docs.get(id);
      if (!e) continue;
      out += `\n---\n\n<!-- ${site}/${id}.md -->\n\n# ${e.data.title}\n\n${e.data.description ? `> ${e.data.description}\n\n` : ''}${plainMarkdown(e.body ?? '')}\n`;
    }
  }
  return new Response(out, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
};
