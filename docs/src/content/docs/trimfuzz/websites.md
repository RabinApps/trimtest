---
title: "Websites"
description: "Let trimfuzz click and type through a website in Chromium, and find errors, broken links, hangs and crashes."
head:
  - tag: title
    content: "Websites | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

trimfuzz starts the site, and lets [Bombadil](https://github.com/antithesishq/bombadil) click and type in it with Chromium.

```toml
[[website]]
name = "shop"
url = "http://localhost:3000/"
server = { command = ["npm", "run", "start"], folder = "apps/web" }
avoid = ["sign out", "delete"]
cookie_env = "SHOP_COOKIE"
```

`trimfuzz discover` without a program writes such a table for Next.js, Nuxt, Astro, Angular, Create React App and Vite. Test the
production build: a development server is slower and shows errors of its own.

| Key | Meaning |
|---|---|
| `name`, `url` | Required. Every session starts on this page |
| `server` | How to start the site: `command`, `folder`, `env`, and `ready_in` seconds. Without it the site must run already, which needs `--allow-network` on Linux |
| `avoid` | Elements that it must not click, as regular expressions for their text |
| `cookie_env` | The environment variable with a cookie to sign in with, as `name=value` |
| `header_env` | The one with a header, as `Name: value` |
| `storage_state_env` | The one with the path of a storage-state file from Playwright |
| `fail_text` | Regular expressions for text on a page that means a failure |
| `rules` | A Bombadil specification. What it exports must hold too |
| `allow_hosts` | Other hosts that the browser may reach. This also needs `--allow-network` on Linux |
| `allow_remote` | `true` allows a `url` that is not on this computer |
| `limits` | Limits that differ from the general ones. `runs_per_second` counts actions |

**It presses every button.** It deletes, sends and buys whatever the site lets it. Use a test database and test keys, never real
ones, and list in `avoid` what must stay. After "sign out" a session sees less, and so can all later ones.

These are failures, with the same bug counted once however it was reached:

- An uncaught error or an unhandled rejection in the page.
- A status of 500 or more from the site itself.
- A 404 or 410 for a page behind a link that was clicked, or for a script or a style of the site. Others can be meant.
- A page that hangs, crashes or uses too much memory, and a server that ends or stops answering.
- What `fail_text` and `rules` say.

The browser reaches no other host. An error that this causes, such as a missing analytics script, is counted but is no failure.
Each run says which pages it saw. When the first page does not load, or has nothing to click, it ends with exit code 2.

A replay does the saved actions again and looks for each element anew, up to five times. When it cannot find them, it says that it
cannot tell, and exits with 2.

What to know:

- **Only Chromium.** Nothing here says how the site works in Safari or Firefox.
- It needs Chrome or Chromium: the one in `CHROME`, in `PATH`, or from `npx playwright install chromium`.
- It works with Bombadil 0.9.0 (MIT licence). When that is not in `PATH`, trimfuzz downloads it from its GitHub release, checks it,
  and keeps it in `~/.cache/trimfuzz`. There is one for Linux and for Macs with Apple silicon. Only Linux has been tried.
- The network of the server is cut too on Linux. A page that needs an outside service then fails, and is reported.
- It works at random, and `--seed` and `--jobs` change nothing. On a page that moves, clicks can miss. No failure is no proof.
- It does not look for dead ends, missing translations, or pages that look wrong.
- Chromium runs without its own sandbox, and other users of the computer can see the cookie and the header in its list of programs
  while it runs. Neither is logged or saved.
