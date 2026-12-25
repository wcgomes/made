import test from "node:test";
import assert from "node:assert/strict";
import {
  BROWSER_ENTRY,
  browserInstruction,
  createBrowserNote,
  type BrowserClient,
} from "../src/integration.ts";

type Put = { sessionID: string; key: string; value: unknown };

function fake(outcomes: Array<"ok" | "reject" | "throw"> = []) {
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

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const SKILL = "/made/plugins/opencode-made/skills/made-browser/SKILL.md";

test("each conversation on screen is told once where the skill is", async () => {
  const { puts, session } = fake();
  const note = createBrowserNote(() => ({ experimental: { session } }), SKILL);
  for (const id of ["ses_a", "ses_a", "ses_b", "ses_a"]) {
    note(id);
    await settle();
  }
  assert.deepEqual(
    puts.map((put) => put.sessionID),
    ["ses_a", "ses_b"],
  );
  assert.equal(puts[0]?.key, BROWSER_ENTRY);
  assert.equal(puts[0]?.value, browserInstruction(SKILL));
  assert.ok(browserInstruction(SKILL).includes(JSON.stringify(SKILL)));
});

test("a refused call is tried again, but not for ever", async () => {
  const { puts, session } = fake(["reject", "throw", "reject", "ok"]);
  const note = createBrowserNote(() => ({ session }), SKILL);
  for (let turn = 0; turn < 6; turn += 1) {
    note("ses_a");
    await settle();
  }
  assert.equal(puts.length, 3);
});

test("a package without the skill and an OpenCode without the call stay silent", () => {
  const { puts, session } = fake();
  createBrowserNote(() => ({ session }), undefined)("ses_a");
  assert.equal(puts.length, 0);
  for (const client of [undefined, {}, { session: {} }] as Array<BrowserClient | undefined>) {
    createBrowserNote(() => client, SKILL)("ses_a");
  }
});
