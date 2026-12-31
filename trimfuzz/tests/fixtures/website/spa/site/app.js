// A single-page app: it changes the address and the page itself, and shows its data after a request.
const main = document.querySelector("main");
let notes = null;

const escape = (text) => text.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);

async function load() {
  notes ??= await (await fetch("/notes.json")).json();
  return notes;
}

const routes = {
  async "/"() {
    const list = await load();
    main.innerHTML = `<h1>Notes</h1><ul>${list.map((n) => `<li><a href="/note/${n.id}">${escape(n.title)}</a></li>`).join("")}</ul>`;
  },
  "/new"() {
    main.innerHTML = `<h1>New note</h1><form><label for="title">Title</label> <input id="title" type="text"> <button>Add</button></form>`;
    main.querySelector("form").addEventListener("submit", async (event) => {
      event.preventDefault();
      const title = main.querySelector("#title").value;
      const list = await load();
      list.push({ id: list.length + 1, title });
      go("/");
    });
  },
  "/about"() {
    main.innerHTML = `<h1>About</h1><p id="clock"></p><button id="version">Version</button>`;
    main.querySelector("#version").addEventListener("click", showVersion);
  },
};

async function showNote(id) {
  const note = (await load()).find((n) => n.id === id);
  main.innerHTML = note ? `<h1>${escape(note.title)}</h1><button id="count">Count words</button><p id="words"></p>` : "<h1>There is no such note</h1>";
  main.querySelector("#count")?.addEventListener("click", () => {
    main.querySelector("#words").textContent = `${countWords(note.title)} words`;
  });
}

function countWords(text) {
  let count = 0;
  for (let at = 0; at < text.length; at = text.indexOf(" ", at) + 1 || text.length) count++;
  return count;
}

async function showVersion() {
  // Looked up first: the visitor may have left this page when the answer comes.
  const clock = main.querySelector("#clock");
  const answer = await fetch("/version.json");
  clock.textContent = answer.ok ? (await answer.json()).version : "unknown";
}

function show() {
  const note = location.pathname.match(/^\/note\/(\d+)$/);
  if (note) return showNote(Number(note[1]));
  return (routes[location.pathname] ?? routes["/"])();
}

function go(path) {
  history.pushState(null, "", path);
  show();
}

document.addEventListener("click", (event) => {
  const link = event.target.closest("a");
  if (!link) return;
  event.preventDefault();
  go(link.getAttribute("href"));
});
addEventListener("popstate", show);
// Something that always moves, as on many real pages.
setInterval(() => {
  const clock = main.querySelector("#clock");
  if (clock && !clock.textContent.includes("unknown")) clock.textContent = new Date().toISOString();
}, 50);
show();
