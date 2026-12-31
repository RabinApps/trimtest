// A static site. `node server.js <folder> <port> [bug]`: the files of `bugs/<bug>` stand in for those of `site`.
const { createServer } = require("node:http");
const { existsSync, readFileSync, statSync } = require("node:fs");
const { extname, join, normalize } = require("node:path");

const [folder, port, bug] = process.argv.slice(2);
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".json": "application/json" };
const roots = [bug && join(folder, "bugs", bug), join(folder, "site")].filter(Boolean);
if (bug && !existsSync(roots[0])) throw new Error(`there is no bug ${bug}`);
const isFile = (path) => existsSync(path) && statSync(path).isFile();

createServer((request, response) => {
  const path = normalize(decodeURIComponent(new URL(request.url, "http://localhost").pathname));
  const wanted = path.endsWith("/") ? `${path}index.html` : path;
  // A single-page app answers every address that is not a file with its only page.
  const names = extname(wanted) === "" && folder.endsWith("spa") ? [wanted, "/index.html"] : [wanted];
  const file = names.flatMap((name) => roots.map((root) => join(root, name))).find(isFile);
  if (!file) return response.writeHead(404, { "content-type": "text/plain" }).end("not found");
  response.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" }).end(readFileSync(file));
}).listen(Number(port), "127.0.0.1");
