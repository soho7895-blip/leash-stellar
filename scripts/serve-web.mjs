#!/usr/bin/env node
// Serves the dashboard at http://localhost:5173/web/ (no build step).
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const types = { ".html": "text/html", ".json": "application/json", ".js": "text/javascript", ".mjs": "text/javascript" };
const allowed = ["web/", "deployments/"];
const port = Number(process.env.PORT ?? 5173);

createServer(async (req, res) => {
  let path = decodeURIComponent(new URL(req.url, "http://x").pathname).replace(/^\/+/, "");
  if (path === "" ) { res.writeHead(302, { location: "/web/" }); return res.end(); }
  if (path.endsWith("/")) path += "index.html";
  path = normalize(path);
  if (!allowed.some((a) => path.startsWith(a))) { res.writeHead(404); return res.end(); }
  try {
    const body = await readFile(join(root, path));
    res.writeHead(200, { "content-type": types[extname(path)] ?? "application/octet-stream" });
    res.end(body);
  } catch { res.writeHead(404); res.end(); }
}).listen(port, () => console.log(`Leash dashboard: http://localhost:${port}/web/`));
