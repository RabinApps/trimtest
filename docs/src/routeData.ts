// Adds a per-page <link rel="alternate" type="text/markdown"> pointing at the page's .md twin.
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';

export const onRequest = defineRouteMiddleware((context) => {
  const { id, head } = context.locals.starlightRoute;
  if (!id || id === 'index') return;
  head.push({
    tag: 'link',
    attrs: { rel: 'alternate', type: 'text/markdown', href: new URL(`/${id}.md`, context.site).href },
    content: '',
  });
});
