'use strict';
// trimtest: records which scripts Chromium and the Playwright worker itself executed while one spec file runs.
// Loaded into the Playwright worker with `NODE_OPTIONS=--require`; writes JSON files to
// $TRIMTEST_PW_COV_DIR. It only observes: every patched method calls straight through, and
// anything that goes wrong in here is recorded as a marker (the spec then keeps its static graph)
// instead of reaching the user's test.
const fs = require('fs');
const path = require('path');

const dir = process.env.TRIMTEST_PW_COV_DIR;
let seq = 0;

function write(kind, body) {
  try {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, `${kind}-${process.pid}-${seq++}.json`), JSON.stringify(body));
  } catch (_) {
    /* a lost record is detected as `incomplete` by the reader (no file at all means static) */
  }
}

const started = new Map(); // page -> { urls: Set, done: bool, p: Promise }

function sourceMappingUrl(src) {
  if (typeof src !== 'string') return undefined;
  const i = src.lastIndexOf('sourceMappingURL=');
  if (i < 1 || !/[#@]\s*$/.test(src.slice(Math.max(0, i - 8), i))) return undefined;
  const rest = src.slice(i + 'sourceMappingURL='.length);
  const end = rest.search(/[\s*]/);
  return end < 0 ? rest : rest.slice(0, end);
}

// [name, called] of every function, or undefined when the names are not the source's: a minified script has
// very long lines. The source map comment is one long line of its own and does not count.
function functionsOf(entry) {
  const src = entry.source;
  if (typeof src !== 'string') return undefined;
  const map = src.lastIndexOf('sourceMappingURL=');
  const code = map < 0 ? src : src.slice(0, map);
  if (code.length / code.split('\n').length > 200) return undefined;
  return names(entry.functions);
}

function names(functions) {
  return (functions || []).filter((f) => f.functionName).map((f) => [f.functionName, f.ranges[0].count > 0]);
}

// What the worker process runs: the spec, its helpers and whatever they import. A spec that opens no page is measured
// by this alone. The `node` mark is written first, so a worker that dies before `exit` is known to be unread.
function measureWorker() {
  // Someone else reads V8 coverage in this process; taking it would reset their counters.
  if (process.env.NODE_V8_COVERAGE) return;
  const { Session } = require('inspector');
  const session = new Session();
  session.connect();
  let failed = false;
  const post = (method, params, then) => session.post(method, params, (e, r) => (e ? (failed = true) : then && then(r)));
  write('mark', { mark: 'node' });
  post('Profiler.enable', {});
  post('Profiler.startPreciseCoverage', { callCount: true, detailed: false });
  process.on('exit', () => {
    post('Profiler.takePreciseCoverage', {}, ({ result }) => {
      const own = result.filter((s) => /^(file:|\/|[a-z]:[\\/])/i.test(s.url) && !/[\\/]node_modules[\\/]/.test(s.url));
      const scripts = own.map((s) => ({ url: s.url, functions: names(s.functions) }));
      if (!failed) write('node', { scripts });
    });
  });
}

async function fetchMap(smu, scriptUrl) {
  if (!smu || smu.startsWith('data:') || !/^https?:/.test(scriptUrl)) return undefined;
  try {
    const r = await fetch(new URL(smu, scriptUrl), { signal: AbortSignal.timeout(5000) });
    return r.ok ? await r.text() : undefined;
  } catch (_) {
    return undefined;
  }
}

async function start(page) {
  if (started.has(page)) return started.get(page).p;
  const st = { urls: new Set(), done: false, p: null };
  started.set(page, st);
  st.p = (async () => {
    try {
      page.on('framenavigated', (f) => {
        try {
          if (f === page.mainFrame()) st.urls.add(f.url());
        } catch (_) {}
      });
      page.on('worker', () => write('mark', { mark: 'worker' }));
      await page.coverage.startJSCoverage({ resetOnNavigation: false, reportAnonymousScripts: false });
      st.on = true;
      const close = page.close;
      page.close = async function (...a) {
        await finish(page);
        return close.apply(this, a);
      };
    } catch (e) {
      // Not Chromium, or someone else already runs a coverage session on this page.
      st.done = true;
      write('mark', { mark: 'unsupported', detail: String((e && e.message) || e) });
    }
  })();
  return st.p;
}

async function finish(page) {
  const st = started.get(page);
  if (!st) return;
  await st.p;
  if (st.done || !st.on) return;
  st.done = true;
  try {
    try { st.urls.add(page.url()); } catch (_) {}
    const entries = await page.coverage.stopJSCoverage();
    const scripts = [];
    for (const e of entries) {
      const ran = (e.functions || []).some((f) => (f.ranges || []).some((r) => r.count > 0));
      if (!ran || !e.url) continue;
      const smu = sourceMappingUrl(e.source);
      scripts.push({ url: e.url, sourceMappingURL: smu, sourceMapText: await fetchMap(smu, e.url), functions: functionsOf(e) });
    }
    write('page', { pageUrls: [...st.urls], scripts });
  } catch (e) {
    write('mark', { mark: 'incomplete', detail: String((e && e.message) || e) });
  }
}

function instrumentContext(ctx) {
  if (!ctx || ctx.__ttCov) return ctx;
  try {
    Object.defineProperty(ctx, '__ttCov', { value: true });
    ctx.on('page', (p) => {
      // A popup is already loading when its `page` event fires, so scripts that ran before coverage started are lost.
      Promise.resolve()
        .then(() => p.opener())
        .then((o) => { if (o) write('mark', { mark: 'incomplete', detail: 'popup page' }); }, () => {});
      void start(p);
    });
    ctx.on('serviceworker', () => write('mark', { mark: 'worker' }));
    for (const p of ctx.pages()) {
      // A page that existed before the hook was installed may already have run scripts.
      let u = 'about:blank';
      try { u = p.url(); } catch (_) {}
      if (u !== 'about:blank') write('mark', { mark: 'incomplete', detail: 'page existed before recording' });
      void start(p);
    }
    const newPage = ctx.newPage;
    ctx.newPage = async function (...a) {
      const p = await newPage.apply(this, a);
      await start(p);
      return p;
    };
    const close = ctx.close;
    ctx.close = async function (...a) {
      await Promise.all(ctx.pages().map(finish));
      return close.apply(this, a);
    };
  } catch (_) {}
  return ctx;
}

function install() {
  const pk = require.resolve('playwright/package.json', { paths: [process.cwd()] });
  const pw = require(require.resolve('playwright-core', { paths: [path.dirname(pk)] }));
  const BT = Object.getPrototypeOf(pw.chromium);
  // `newContext`, `newPage` and reused contexts all go through `_innerNewContext`.
  let patched = false;
  const patchBrowserClass = (B) => {
    const inner = B._innerNewContext;
    const via = typeof inner === 'function' ? '_innerNewContext' : 'newContext';
    const orig = B[via];
    B[via] = async function (...a) {
      return instrumentContext(await orig.apply(this, a));
    };
    const close = B.close;
    B.close = async function (...a) {
      try {
        for (const c of this.contexts()) await Promise.all(c.pages().map(finish));
      } catch (_) {}
      return close.apply(this, a);
    };
  };
  for (const name of ['launch', 'connect', 'connectOverCDP']) {
    const orig = BT[name];
    if (typeof orig !== 'function') continue;
    BT[name] = async function (...a) {
      const b = await orig.apply(this, a);
      try {
        if (!patched) {
          patched = true;
          patchBrowserClass(Object.getPrototypeOf(b));
        }
        for (const c of b.contexts()) instrumentContext(c);
      } catch (_) {}
      return b;
    };
  }
  const lpc = BT.launchPersistentContext;
  BT.launchPersistentContext = async function (...a) {
    return instrumentContext(await lpc.apply(this, a));
  };
  // Pages still collecting when the worker exits cannot be read any more: the reader treats that as
  // "no measurement" and the spec keeps its static graph.
  process.on('exit', () => {
    for (const st of started.values()) {
      if (st.on && !st.done) {
        st.done = true;
        try {
          fs.mkdirSync(dir, { recursive: true });
          fs.writeFileSync(path.join(dir, `mark-${process.pid}-${seq++}.json`), JSON.stringify({ mark: 'incomplete', detail: 'page still open at exit' }));
        } catch (_) {}
      }
    }
  });
}

if (dir && /workerProcessEntry/.test(process.argv[1] || '')) {
  try {
    measureWorker();
  } catch (_) {
    /* not measured: a spec without pages keeps its static graph */
  }
  try {
    install();
  } catch (e) {
    write('mark', { mark: 'unsupported', detail: `hook not installed: ${(e && e.message) || e}` });
  }
}
