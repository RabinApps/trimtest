// What Bombadil runs for trimfuzz. `SETTINGS` and the exports of the project's own rules are added around this text.
// It runs twice: in the page, where the `extract` functions read it, and outside, where actions are picked.
import { always } from "@antithesishq/bombadil";
import { actions, extract, weighted } from "@antithesishq/bombadil/browser";
import { defaultActions } from "@antithesishq/bombadil/browser/defaults";
import { clicks, hovers } from "@antithesishq/bombadil/browser/defaults/actions";

if (typeof document !== "undefined") {
  // The browser would forget all requests after the first 250.
  performance.setResourceTimingBufferSize(100000);
  signIn();
}

/** Puts back what a storage-state file says is in `localStorage`, once, so that signing out still works. */
function signIn() {
  const mine = SETTINGS.storage.filter((o) => o.origin === location.origin).flatMap((o) => o.localStorage ?? []);
  if (mine.length === 0 || sessionStorage.getItem("trimfuzz")) return;
  sessionStorage.setItem("trimfuzz", "1");
  for (const { name, value } of mine) localStorage.setItem(name, value);
}

const trimfuzz = extract((state) => {
  const { document, performance, location } = state.window;
  // The only place that runs once for each action, so the only one that can slow Bombadil down.
  const until = performance.now() + SETTINGS.pause;
  while (performance.now() < until);
  const [navigation] = performance.getEntriesByType("navigation");
  const text = SETTINGS.failText.length > 0 ? (document.body?.innerText ?? "") : "";
  return {
    now: Date.now(),
    url: location.href,
    // Tells one load of a page from the next.
    load: performance.timeOrigin,
    status: navigation?.responseStatus ?? 0,
    errors: state.errors.uncaughtExceptions.map((e) => ({
      rejection: e.text.includes("(in promise)"),
      text: e.remote_object?.description ?? String(e.remote_object?.value ?? e.text),
      frames: (e.stacktrace ?? []).concat(e.url ? [{ name: "", url: e.url, line: e.line, column: e.column }] : []).slice(0, 10),
    })),
    requests: performance
      .getEntriesByType("resource")
      .filter((r) => r.responseStatus >= 400 || (r.responseStatus === 0 && r.transferSize === 0 && new URL(r.name).host !== location.host))
      .map((r) => ({ url: r.name, by: r.initiatorType, status: r.responseStatus, at: r.startTime })),
    failText: SETTINGS.failText.flatMap((pattern, i) => (new RegExp(pattern).test(text) ? [i] : [])),
  };
}).setStateKeyBehavior("excluded");

// A recorded fingerprint, and one that Bombadil has just taken, name their parts differently.
const PARTS = { role: "role", accessible_name: "accessibleName", href: "href", name_attr: "nameAttr", placeholder: "placeholder", input_type: "inputType", text_content: "textContent", structural_path: "structuralPath" };

/** Whether two fingerprints are of the same element. Numbers may differ, because a page can count something. */
function same(recorded, now) {
  if (recorded.tag !== now.tag) return false;
  if (recorded.test_id || now.testId) return recorded.test_id === now.testId;
  if (recorded.id || now.id) return recorded.id === now.id;
  const plain = (text) => (text ?? "").replace(/\d+/g, "_");
  return Object.entries(PARTS).every(([a, b]) => plain(recorded[a]) === plain(now[b]));
}

const leaves = (tree) => ("value" in tree ? [tree.value] : tree.branches.flatMap(([, t]) => leaves(t)));

/** The recorded action as it can be done on the page as it is now, or nothing when its element is not there. */
function possible(action) {
  if (typeof action === "string") return action;
  const [kind] = Object.keys(action);
  const details = action[kind];
  if (kind === "TypeText") return { TypeText: { text: { CharSet: [{ Literal: details.text }] } } };
  if (kind === "Custom") return { Custom: { name: details.name, args: details.arguments } };
  if (kind === "MouseDrag") return { MouseDrag: { from: details.from, to: details.to, steps: details.steps, delayMillis: details.delay_millis } };
  if (kind !== "Click" && kind !== "Hover") return action;
  const away = ({ point }) => Math.hypot(point.x - details.point.x, point.y - details.point.y);
  const [nearest] = leaves((kind === "Click" ? clicks : hovers).generate())
    .filter((a) => same(details.fingerprint, a[kind].fingerprint))
    .sort((a, b) => away(a[kind]) - away(b[kind]));
  return nearest;
}

let next = 0;
let lastPlace = null;
let waitingSince = null;
let ended = false;

/** Goes through the recorded actions. Waits a while for an element that is not there or that
 * moves, and then leaves the action out or does it all the same. */
function replay() {
  const now = trimfuzz.current.now;
  while (next < SETTINGS.replay.length) {
    const action = possible(SETTINGS.replay[next]);
    const place = JSON.stringify(action?.Click?.point);
    const moves = SETTINGS.careful && place !== lastPlace;
    lastPlace = place;
    if (!action || moves) {
      waitingSince ??= now;
      if (now - waitingSince < SETTINGS.patience) return ["Wait"];
    }
    next++;
    waitingSince = null;
    if (action) return [action];
  }
  // An error can come a little after the action that causes it.
  waitingSince ??= now;
  ended = now - waitingSince >= SETTINGS.settle;
  return ["Wait"];
}

const unwanted = SETTINGS.avoidText.map((pattern) => new RegExp(pattern, "i"));
const avoided = ({ Click: click }) =>
  click &&
  (SETTINGS.avoid.some((f) => same(f, click.fingerprint)) ||
    unwanted.some((r) => r.test(click.fingerprint.accessibleName ?? "") || r.test(click.fingerprint.textContent ?? "")));
const explore = weighted([
  [1000, defaultActions.filter((action) => !avoided(action))],
  // Bombadil stops with an error when there is nothing to do.
  [1, actions(() => ["Wait"])],
]);

export const trimfuzzWalk = SETTINGS.replay ? actions(replay) : explore;
/** Fails at the end of a replay, which is how to make Bombadil stop. */
export const trimfuzzGoesOn = always(() => trimfuzz.current !== undefined && !ended);
