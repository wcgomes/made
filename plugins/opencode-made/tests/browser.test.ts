import test from "node:test";
import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  BROWSER_ENTRY,
  DESKTOP_ENTRY,
  browserInstruction,
  createBrowserNote,
  createIntegration,
  desktopInstruction,
  findBrowserSkill,
  findDesktopSkill,
  type BrowserClient,
  type TuiPluginContext,
} from "../src/integration.ts";
import { PROTOCOL_VERSION } from "../src/protocol.ts";

type Put = { sessionID: string; key: string; value: unknown };
type Outcome = "ok" | "reject" | "throw";

function fake(outcomes: Outcome[] = []) {
  const puts: Put[] = [];
  const entry = {
    put(input: Put): Promise<void> {
      puts.push(input);
      const outcome = outcomes.shift() ?? "ok";
      if (outcome === "throw") throw new Error("no service");
      return outcome === "ok" ? Promise.resolve() : Promise.reject(new Error("refused"));
    },
  };
  return { puts, session: { instructions: { entry } } };
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const running = () => false;
const SKILL = "/made/plugins/opencode-made/skills/made-browser/SKILL.md";

test("the integration tells each conversation once, when it is on screen", async () => {
  const { puts, session } = fake();
  let tabs = [
    { sessionID: "ses_a", title: "A", active: true },
    { sessionID: "ses_b", title: "B", active: false },
  ];
  const context = {
    client: { experimental: { session } },
    options: {
      made: {
        bridgeUrl: "ws://127.0.0.1:9",
        token: "x".repeat(64),
        paneId: "pane-1",
        protocolVersion: PROTOCOL_VERSION,
        appVersion: "0.1.0-test",
      },
    },
    ui: {
      tabs: { enabled: () => true, list: () => tabs },
      toast: { show: () => {} },
    },
    data: { session: { get: () => undefined } },
  } as unknown as TuiPluginContext;
  let refresh = () => {};
  const start = (files: { browserSkill?: string }) =>
    createIntegration(
      context,
      (fn) => {
        refresh = fn;
        fn();
      },
      {},
      files,
    );

  start({})();
  assert.equal(puts.length, 0);

  const dispose = start({ browserSkill: SKILL });
  try {
    refresh();
    assert.deepEqual(puts, [
      { sessionID: "ses_a", key: BROWSER_ENTRY, value: browserInstruction(SKILL) },
    ]);
    tabs = tabs.map((tab) => ({ ...tab, active: !tab.active }));
    refresh();
    refresh();
    assert.deepEqual(
      puts.map((put) => put.sessionID),
      ["ses_a", "ses_b"],
    );
  } finally {
    dispose();
  }
});

const DESKTOP = "/made/plugins/opencode-made/skills/made-desktop/SKILL.md";

/** Starts the integration of one conversation on screen, without a bridge. */
function onScreen(
  create: typeof createIntegration,
  session: ReturnType<typeof fake>["session"],
  files: { browserSkill?: string; desktopSkill?: string },
): () => void {
  const context = {
    client: { session },
    options: {
      made: {
        bridgeUrl: "ws://127.0.0.1:9",
        token: "x".repeat(64),
        paneId: "pane-1",
        protocolVersion: PROTOCOL_VERSION,
        appVersion: "0.1.0-test",
      },
    },
    ui: {
      tabs: { enabled: () => true, list: () => [{ sessionID: "ses_a", title: "A", active: true }] },
      toast: { show: () => {} },
    },
    data: { session: { get: () => undefined } },
  } as unknown as TuiPluginContext;
  return create(context, (fn) => fn(), {}, files);
}

test("a package with both skills tells the conversation of each", () => {
  const { puts, session } = fake();
  onScreen(createIntegration, session, { browserSkill: SKILL, desktopSkill: DESKTOP })();
  assert.deepEqual(puts, [
    { sessionID: "ses_a", key: BROWSER_ENTRY, value: browserInstruction(SKILL) },
    { sessionID: "ses_a", key: DESKTOP_ENTRY, value: desktopInstruction(DESKTOP) },
  ]);
  assert.equal(DESKTOP_ENTRY, "made-desktop");
  const text = desktopInstruction(DESKTOP);
  assert.ok(text.includes(JSON.stringify(DESKTOP)));
  assert.ok(text.split(/(?<=\.)\s+(?=[A-Z])/).length <= 3);
});

test("a package with only the browser's skill says nothing of the desktop", () => {
  const { puts, session } = fake();
  onScreen(createIntegration, session, { browserSkill: SKILL })();
  assert.deepEqual(
    puts.map((put) => put.key),
    [BROWSER_ENTRY],
  );
});

test("a failing call for one entry does not stop the other", async () => {
  for (const outcome of ["reject", "throw"] as const) {
    const { puts, session } = fake([outcome]);
    const dispose = onScreen(createIntegration, session, {
      browserSkill: SKILL,
      desktopSkill: DESKTOP,
    });
    await wait(0);
    assert.deepEqual(
      puts.map((put) => put.key),
      [BROWSER_ENTRY, DESKTOP_ENTRY],
    );
    dispose();
  }
});

test("the integration finds the desktop skill of its own package", async () => {
  const root = mkdtempSync(join(tmpdir(), "made-plugin-"));
  try {
    assert.equal(findDesktopSkill(pathToFileURL(join(root, "tui.ts")).href), undefined);
    cpSync(new URL("../src/", import.meta.url), join(root, "src"), { recursive: true });
    const folder = join(root, "skills", "made-desktop");
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "SKILL.md"), "");
    const packaged = await import(pathToFileURL(join(root, "src", "integration.ts")).href);
    const { puts, session } = fake();
    onScreen(packaged.createIntegration, session, {})();
    assert.deepEqual(
      puts.map((put) => put.key),
      [DESKTOP_ENTRY],
    );
    assert.ok(String(puts[0]?.value).includes("made-desktop"));
  } finally {
    rmSync(root, { recursive: true });
  }
});

test("a refused call is tried again after a wait, but not for ever", async () => {
  const { puts, session } = fake(["reject", "throw", "reject", "ok"]);
  const note = createBrowserNote(() => ({ session }), SKILL, running, [20, 20]);
  for (let turn = 0; turn < 6; turn += 1) note("ses_a");
  await wait(0);
  assert.equal(puts.length, 1);
  await wait(200);
  assert.equal(puts.length, 3);
});

test("nothing is tried again after the plugin was unloaded", async () => {
  const { puts, session } = fake(["reject"]);
  let stopped = false;
  createBrowserNote(() => ({ session }), SKILL, () => stopped, [20])("ses_a");
  stopped = true;
  await wait(100);
  assert.equal(puts.length, 1);
});

test("an OpenCode without the call stays silent", async () => {
  for (const client of [undefined, {}, { session: {} }] as Array<BrowserClient | undefined>) {
    createBrowserNote(() => client, SKILL, running)("ses_a");
  }
  await wait(0);
});

test("the skill is found only in a package that has it", () => {
  const root = mkdtempSync(join(tmpdir(), "made-plugin-"));
  try {
    const entry = pathToFileURL(join(root, "tui.ts")).href;
    assert.equal(findBrowserSkill(entry), undefined);
    const folder = join(root, "skills", "made-browser");
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "SKILL.md"), "");
    assert.equal(findBrowserSkill(entry), join(folder, "SKILL.md"));
    assert.equal(findBrowserSkill("not a url"), undefined);
  } finally {
    rmSync(root, { recursive: true });
  }
});
