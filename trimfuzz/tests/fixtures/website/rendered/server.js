// A site that makes its pages on the server. `node server.js <port> [bug]`.
const { createServer } = require("node:http");

const [port, bug] = process.argv.slice(2);
const tasks = ["Water the plants", "Pay the rent"];
const escape = (text) => text.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
const page = (body) => `<!doctype html><html lang="en"><title>Tasks</title><nav><a href="/">Tasks</a> <a href="/search">Search</a> <a href="/report">Report</a></nav>${body}</html>`;

const routes = {
  "GET /": () => page(`<h1>Tasks</h1><ul>${tasks.map((t) => `<li>${escape(t)}</li>`).join("")}</ul>
    <form method="post" action="/add"><label for="task">New task</label> <input id="task" name="task" type="text"> <button>Add</button></form>`),
  "POST /add": (form) => {
    const task = (form.get("task") ?? "").trim();
    if (task) tasks.splice(0, Math.max(0, tasks.length - 9), task);
    return { to: "/" };
  },
  "GET /search": (form) => {
    const words = form.get("q") ?? "";
    // The text that someone types becomes a pattern.
    const pattern = new RegExp(bug === "form-500" ? words : words.replace(/[^\p{L}\p{N}]/gu, "\\$&").replace(/\\(?=[^\x21-\x7e])/g, ""), "i");
    const found = words ? tasks.filter((t) => pattern.test(t)) : [];
    return page(`<h1>Search</h1><form action="/search"><label for="q">Words</label> <input id="q" name="q" type="text" value="${escape(words)}"> <button>Search</button></form><p>${found.length} found</p>`);
  },
  "GET /report": () => page(`<h1>Report</h1><p>${tasks.length} tasks</p><form action="/report/print"><button>Print</button></form>`),
  "GET /report/print": () => {
    if (bug === "no-answer") return new Promise(() => {});
    if (bug === "server-crash") setImmediate(() => tasks.missing.print());
    return page("<h1>Printed</h1>");
  },
};

async function answer(request) {
  const url = new URL(request.url, "http://localhost");
  if (process.env.SESSION && !(request.headers.cookie ?? "").includes(`session=${process.env.SESSION}`)) {
    return { status: 401, body: page("<h1>Please sign in</h1>") };
  }
  const route = routes[`${request.method} ${url.pathname}`];
  if (!route) return { status: 404, body: page("<h1>Not found</h1>") };
  let sent = "";
  for await (const part of request) sent += part;
  const result = await route(request.method === "POST" ? new URLSearchParams(sent) : url.searchParams);
  return result.to ? { status: 303, to: result.to } : { status: 200, body: result };
}

createServer(async (request, response) => {
  try {
    const { status, body, to } = await answer(request);
    response.writeHead(status, { "content-type": "text/html; charset=utf-8", ...(to && { location: to }) }).end(body);
  } catch (error) {
    console.error(error);
    response.writeHead(500, { "content-type": "text/html" }).end(page("<h1>Something went wrong</h1>"));
  }
}).listen(Number(port), "127.0.0.1");
