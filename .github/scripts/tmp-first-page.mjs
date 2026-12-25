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
async function viaCli(name, extra, first) {
  const seen = [];
  for (let i = 0; i < N; i++) {
    const d = mkdtempSync(join(tmpdir(), "mbf"));
    writeFileSync(join(d, "c.json"), "{}");
    const env = { ...process.env, AGENT_BROWSER_SESSION: "b", AGENT_BROWSER_SOCKET_DIR: d, AGENT_BROWSER_CONFIG: join(d, "c.json"), TMP: d, TEMP: d, TMPDIR: d, AGENT_BROWSER_EXECUTABLE_PATH: chrome, AGENT_BROWSER_ARGS: "--force-device-scale-factor=1.5" + extra };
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
async function raw(name, page, wait, fresh) {
  for (let i = 0; i < N; i++) {
    const d = mkdtempSync(join(tmpdir(), "mbr"));
    const args = ["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-background-networking", "--disable-component-update", "--disable-default-apps", "--disable-sync", "--disable-features=Translate", "--use-mock-keychain", "--headless=new", "--enable-unsafe-swiftshader", "--window-size=1280,720", `--user-data-dir=${d}`, "--force-device-scale-factor=1.5", ...page];
    const c = spawn(chrome, args, { stdio: "ignore" });
    const f = join(d, "DevToolsActivePort");
    while (!existsSync(f) || readFileSync(f, "utf8").split("\n").length < 2) await sleep(10);
    const [port, path] = readFileSync(f, "utf8").split("\n");
    const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
    await new Promise((r) => (ws.onopen = r));
    const t0 = Date.now(); const log = []; let id = 0; const wait4 = new Map();
    ws.onmessage = (m) => { const x = JSON.parse(m.data); if (x.id) { wait4.get(x.id)?.(x); return; } const p = x.params; if (/^(Page\.(frame|navig|lifecycle|load)|Network\.(request|loading|response)|Target\.(targetInfo|targetC|targetD)|Inspector)/.test(x.method)) log.push(`${Date.now() - t0} ${x.method} ${p.url ?? p.frame?.url ?? p.targetInfo?.url ?? p.request?.url ?? ""} ${p.name ?? p.reason ?? p.errorText ?? p.navigationType ?? p.targetInfo?.type ?? ""} ${(p.loaderId ?? p.frame?.loaderId ?? "").slice(0, 6)}`); };
    const send = (method, params = {}, sessionId) => new Promise((r) => { const n = ++id; wait4.set(n, r); ws.send(JSON.stringify({ id: n, method, params, sessionId })); });
    await send("Target.setDiscoverTargets", { discover: true });
    let t = (await send("Target.getTargets")).result.targetInfos.filter((x) => x.type === "page");
    log.push(`${Date.now() - t0} TABS ${t.map((x) => JSON.stringify(x.url)).join(" ")}`);
    let target = t.find((x) => !x.url.startsWith("chrome://"))?.targetId;
    if (fresh || !target) target = (await send("Target.createTarget", { url: "about:blank" })).result.targetId;
    const s = (await send("Target.attachToTarget", { targetId: target, flatten: true })).result.sessionId;
    for (const m of ["Page.enable", "Runtime.enable", "Network.enable"]) await send(m, {}, s);
    await send("Page.setLifecycleEventsEnabled", { enabled: true }, s);
    if (wait) await sleep(wait);
    log.push(`${Date.now() - t0} NAVIGATE`);
    const r = (await send("Page.navigate", { url }, s)).result;
    log.push(`${Date.now() - t0} ANSWER ${r.errorText ?? "ok"} ${(r.loaderId ?? "").slice(0, 6)}`);
    await sleep(400);
    console.log(`RAW ${name} ${i}: ${r.errorText ?? "ok"}`);
    if (r.errorText || i === 0) console.log(log.map((l) => "    " + l).slice(0, 45).join("\n"));
    ws.close(); c.kill(); await sleep(300); try { rmSync(d, { recursive: true, force: true }); } catch {}
  }
}
await viaCli("start page", "\nabout:blank", []);
await viaCli("no start page", "", []);
await viaCli("blank first", "\nabout:blank", [["open", "about:blank"]]);
await viaCli("blank first, 1 s", "\nabout:blank", [["open", "about:blank"], 1000]);
await raw("start page", ["about:blank"], 0, false);
await raw("start page, 1 s", ["about:blank"], 1000, false);
await raw("no start page, own tab", [], 0, true);
server.close(); process.exit(0);
