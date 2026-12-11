// Serves every docs page as plain markdown at `<page url>.md`, so agents never have to parse HTML.
import type { APIRoute, GetStaticPaths } from 'astro';
import { getCollection } from 'astro:content';
// @ts-ignore: plain .mjs, so `node --test` runs it without a build
import { plainMarkdown } from '../lib/plain-markdown.mjs';

export const getStaticPaths = (async () => {
  const docs = await getCollection('docs');
  // The splash home page is MDX with components; llms.txt covers it.
  return docs.filter((e) => e.id !== 'index' && e.id !== '404').map((entry) => ({ params: { slug: entry.id }, props: { entry } }));
}) satisfies GetStaticPaths;

export const GET: APIRoute = ({ props }) => {
  const { entry } = props as { entry: Awaited<ReturnType<typeof getCollection<'docs'>>>[number] };
  const { title, description } = entry.data;
  const body = `# ${title}\n\n${description ? `> ${description}\n\n` : ''}${plainMarkdown(entry.body ?? '')}\n`;
  return new Response(body, { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
};
