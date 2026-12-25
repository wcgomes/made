// Temporary: what aborts the first page on Windows.
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, writeFileSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import http from "node:http";
const [cli, chrome] = process.argv.slice(2);
const N = Number(process.env.REPS || 6);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let hits = [];
const server = http.createServer((q, s) => { hits.push(q.url); s.setHeader("Content-Type", "text/html"); s.end("<title>t</title>hi"); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/agent`;
const run = (env, args) => new Promise((r) => { let out = ""; const c = spawn(cli, args, { env }); c.stdout.on("data", (d) => (out += d)); c.stderr.on("data", (d) => (out += d)); c.on("exit", (code) => r({ code, out: out.trim() })); });
async function viaCli(name, extra, first, ci) {
  const seen = [];
  for (let i = 0; i < N; i++) {
    const d = mkdtempSync(join(tmpdir(), "mbf"));
    writeFileSync(join(d, "c.json"), "{}");
    const env = { ...process.env, AGENT_BROWSER_SESSION: "b", AGENT_BROWSER_SOCKET_DIR: d, AGENT_BROWSER_CONFIG: join(d, "c.json"), TMP: d, TEMP: d, TMPDIR: d, AGENT_BROWSER_EXECUTABLE_PATH: chrome, AGENT_BROWSER_ARGS: "--force-device-scale-factor=1.5" + extra };
    if (!ci) delete env.CI;
    hits = [];
    for (const a of first) { if (typeof a === "number") await sleep(a); else await run(env, a); }
    const one = await run(env, ["open", url]);
    const h = hits.length;
    const two = one.code ? await run(env, ["open", url]) : null;
    seen.push(one.code ? `FAIL(hits ${h}, again ${two.code ? "FAIL" : "ok"})` : "ok");
    await run(env, ["close"]);
  }
  console.log(`CLI ${name}: ${seen.join(" ")}`);
}
const tally = {}; const shown = {};
async function raw(name, extra, wait = 0, env = {}) {
  const d = mkdtempSync(join(tmpdir(), "mbr"));
  const args = ["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-background-networking", "--disable-component-update", "--disable-default-apps", "--disable-sync", "--use-mock-keychain", "--headless=new", "--enable-unsafe-swiftshader", "--window-size=1280,720", `--user-data-dir=${d}`, ...(extra.some((x) => x.startsWith("--disable-features")) ? [] : ["--disable-features=Translate"]), ...(extra.some((x) => x.startsWith("--enable-features")) ? [] : ["--enable-features=NetworkService,NetworkServiceInProcess"]), ...extra, "about:blank"];
  const c = spawn(chrome, args, { stdio: "ignore", env: { ...process.env, ...env } });
  const f = join(d, "DevToolsActivePort");
  while (!existsSync(f) || readFileSync(f, "utf8").split("\n").length < 2) await sleep(5);
  const [port, path] = readFileSync(f, "utf8").split("\n");
  const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
  await new Promise((r) => (ws.onopen = r));
  const t0 = Date.now(); const log = []; let id = 0; const w = new Map();
  ws.onmessage = (m) => { const x = JSON.parse(m.data); if (x.id) { w.get(x.id)?.(x); return; } log.push(`${Date.now() - t0} ${x.method} ${JSON.stringify(x.params).slice(0, 330)}`); };
  const send = (method, params = {}, sessionId) => new Promise((r) => { const n = ++id; w.set(n, r); ws.send(JSON.stringify({ id: n, method, params, sessionId })); });
  await send("Target.setDiscoverTargets", { discover: true });
  const target = (await send("Target.getTargets")).result.targetInfos.find((x) => x.type === "page").targetId;
  const s = (await send("Target.attachToTarget", { targetId: target, flatten: true })).result.sessionId;
  for (const m of ["Page.enable", "Network.enable"]) await send(m, {}, s);
  if (wait) await sleep(wait);
  const at = Date.now() - t0;
  const r = (await send("Page.navigate", { url }, s)).result;
  const done = Date.now() - t0;
  let again = "";
  if (r.errorText) again = (await send("Page.navigate", { url }, s)).result.errorText ?? "ok";
  (tally[name] ??= []).push(r.errorText ? `X@${at}-${done}/${again}` : `ok@${at}-${done}`);
  if (r.errorText && !shown[name] && Object.keys(shown).length < 2) { shown[name] = 1; await sleep(300); console.log(`== ${name}`); console.log(log.map((l) => "    " + l).slice(0, 40).join("\n")); }
  ws.close(); c.kill(); await sleep(150); try { rmSync(d, { recursive: true, force: true }); } catch {}
}
const variants = [
  ["base", []],
  ["no sandbox", ["--no-sandbox"]],
  ["no net-in-process", ["--enable-features=NetworkService"]],
  ["no component ext pages", ["--disable-component-extensions-with-background-pages"]],
  ["no extensions", ["--disable-extensions"]],
  ["both ext flags", ["--disable-extensions", "--disable-component-extensions-with-background-pages"]],
  ["no proxy", ["--no-proxy-server"]],
  ["no https upgrades", ["--disable-features=Translate,HttpsUpgrades,HttpsFirstBalancedModeAutoEnable"]],
  ["no gpu", ["--disable-gpu"]],
  ["wait 250", [], 250],
  ["wait 500", [], 500],
];
const until = Date.now() + Number(process.env.SECONDS || 240) * 1000;
for (let i = 0; i < 14 && Date.now() < until; i++) for (const [n, x, wait] of variants) await raw(n, x, wait);
for (const [n] of variants) { const r = tally[n]; console.log(`RAW ${n}: ${r.filter((x) => x[0] === "X").length} of ${r.length} fail | ${r.join(" ")}`); }
await viaCli("sandboxed, start page", "\nabout:blank", [], false);
await viaCli("sandboxed, no start page", "", [], false);
await viaCli("sandboxed, blank first", "\nabout:blank", [["open", "about:blank"]], false);
await viaCli("CI, no sandbox", "\nabout:blank", [], true);
server.close(); process.exit(0);
