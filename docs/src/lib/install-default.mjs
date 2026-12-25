// Which install tab a visitor's machine should open on. Self-contained on purpose: astro.config.mjs inlines this
// function's source into a <head> script, so it must not reference anything outside its own body.
// Returns a tab label from src/components/InstallTabs.mdx, or null to keep the page default.
export function defaultInstallTab(platform, userAgent, maxTouchPoints) {
  const p = String(platform || '');
  const ua = String(userAgent || '');
  // Phones and tablets cannot run the installers; an iPad can pose as a Mac, so check touch points too.
  if (/android|iphone|ipad|ipod|mobile/i.test(ua)) return null;
  if (/mac/i.test(p) && maxTouchPoints > 1) return null;
  if (/win/i.test(p) || (!p && /windows/i.test(ua))) return 'Windows';
  if (/mac|linux|x11|cros/i.test(p) || (!p && /macintosh|linux|x11/i.test(ua))) return 'macOS and Linux';
  return null;
}
