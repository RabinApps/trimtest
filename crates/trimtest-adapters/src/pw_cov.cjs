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

const started = new Map(); // page -> { urls: Set, done: bool, p: Promise, read }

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

// Reads what one page runs. V8 forgets what a document ran once the page leaves it, a reload included, and by the time
// a navigation can be noticed its counts are out of reach. The scripts a document loaded are known as they load, so the
// ones it takes with it count as run in full.
async function measure(page) {
  const cdp = await page.context().newCDPSession(page);
  const loaded = new Map(); // script id -> { url, smu, readable, context }, for the documents that are open
  const ran = new Map(); // url -> { smu, readable, functions: name -> called }
  let shared = false;

  const entry = (url, smu, readable) => {
    const e = ran.get(url) || { readable: true, functions: new Map() };
    ran.set(url, e);
    e.smu = smu || e.smu;
    e.readable = e.readable && readable;
    return e;
  };
  const leave = (context) => {
    for (const [id, s] of loaded) {
      if (context !== undefined && s.context !== context) continue;
      entry(s.url, s.smu, false);
      loaded.delete(id);
    }
  };
  cdp.on('Debugger.scriptParsed', (e) => {
    if (!e.url || e.url.startsWith('__playwright')) return;
    // A minified script has very long lines, and its names are not the source's. The source map comment is one long
    // line of its own and does not count.
    const code = e.length - (e.sourceMapURL || '').length;
    const readable = code / (e.endLine - e.startLine + 1) <= 200;
    loaded.set(e.scriptId, { url: e.url, smu: e.sourceMapURL || undefined, readable, context: e.executionContextId });
  });
  cdp.on('Debugger.paused', () => { cdp.send('Debugger.resume').catch(() => {}); });
  cdp.on('Runtime.executionContextsCleared', () => leave());
  cdp.on('Runtime.executionContextDestroyed', (e) => leave(e.executionContextId));
  await cdp.send('Runtime.enable');
  await cdp.send('Profiler.enable');
  await cdp.send('Profiler.startPreciseCoverage', { callCount: true, detailed: true });
  await cdp.send('Debugger.enable');
  await cdp.send('Debugger.setSkipAllPauses', { skip: true });

  // Reading the counts resets them, so a test that reads coverage itself and this would each see a part.
  const own = page.coverage && page.coverage.startJSCoverage;
  if (own) {
    page.coverage.startJSCoverage = function (...a) {
      shared = true;
      return own.apply(this, a);
    };
  }
  return async () => {
    if (shared) throw new Error('the test reads coverage itself');
    const { result } = await cdp.send('Profiler.takePreciseCoverage');
    for (const r of result) {
      const s = loaded.get(r.scriptId);
      if (!s || !r.functions.some((f) => f.ranges.some((x) => x.count > 0))) continue;
      const e = entry(s.url, s.smu, s.readable);
      for (const [name, called] of names(r.functions)) e.functions.set(name, called || e.functions.get(name) || false);
    }
    await cdp.detach().catch(() => {});
    return ran;
  };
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
      st.read = await measure(page);
      st.on = true;
      const close = page.close;
      page.close = async function (...a) {
        await finish(page);
        return close.apply(this, a);
      };
    } catch (e) {
      // Not Chromium.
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
    const scripts = [];
    for (const [url, e] of await st.read()) {
      const functions = e.readable ? [...e.functions] : undefined;
      scripts.push({ url, sourceMappingURL: e.smu, sourceMapText: await fetchMap(e.smu, url), functions });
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
