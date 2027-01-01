// The `.md` twins and llms-full.txt serve a page's source. For an MDX page that source holds imports and components
// that mean nothing to a reader of plain markdown: drop the imports and diagram components (the page also states them in text), and turn each tab into a heading.
export function plainMarkdown(body) {
  const out = [];
  let fence = null; // the marker that closes the open code block
  for (const line of body.split('\n')) {
    const marker = line.match(/^\s*(`{3,}|~{3,})/)?.[1];
    if (fence) {
      out.push(line);
      if (marker?.startsWith(fence) && line.trim() === marker) fence = null;
      continue;
    }
    if (marker) fence = marker;
    else if (/^import\s.*\sfrom\s+['"][^'"]+['"];?\s*$/.test(line) || /^\s*(<\/?Tabs\b[^>]*>|<\/TabItem>|<(TraceFlow|SelectionPipeline|SelectiveTestsFigure|Top100)\b[^>]*\/>)\s*$/.test(line)) continue;
    const label = !marker && line.match(/^\s*<TabItem\s[^>]*?label="([^"]*)"[^>]*>\s*$/)?.[1];
    const text = label ? `### ${label}` : line;
    // Removed lines must not leave runs of blank ones behind.
    if (text.trim() === '' && (out.length === 0 || out.at(-1).trim() === '')) continue;
    out.push(text);
  }
  while (out.length && out.at(-1).trim() === '') out.pop();
  return out.join('\n');
}
