// Adds a per-page <link rel="alternate" type="text/markdown"> pointing at the page's .md twin.
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';

export const onRequest = defineRouteMiddleware((context) => {
  const { id, head, entry } = context.locals.starlightRoute;
  const url = new URL(id && id !== 'index' ? `/${id}/` : '/', context.site).href;
  const ld = (data: object) =>
    head.push({
      tag: 'script',
      attrs: { type: 'application/ld+json' },
      // `<` is escaped so that no title or description can close the script element.
      content: JSON.stringify({ '@context': 'https://schema.org', ...data }).replace(/</g, '\\u003c'),
    });
  if (!id || id === 'index') {
    const type = head.find((t) => t.attrs?.property === 'og:type');
    if (type?.attrs) type.attrs.content = 'website';
    ld({
      '@type': 'SoftwareApplication',
      name: 'trimtest',
      description: entry.data.description,
      url,
      applicationCategory: 'DeveloperApplication',
      operatingSystem: 'Linux, macOS, Windows',
      offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD' },
      sameAs: ['https://github.com/RabinApps/trimtest', 'https://crates.io/crates/trimtest'],
    });
    return;
  }
  if (id === '404') {
    head.push({ tag: 'meta', attrs: { name: 'robots', content: 'noindex' }, content: '' });
    return;
  }
  ld({
    '@type': id === 'blog/first-release' ? 'BlogPosting' : 'TechArticle',
    headline: entry.data.title,
    description: entry.data.description,
    url,
  });
  head.push({
    tag: 'link',
    attrs: { rel: 'alternate', type: 'text/markdown', href: new URL(`/${id}.md`, context.site).href },
    content: '',
  });
});
