import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

// OpenCode injects these modules when it loads a plugin.
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    switch (specifier) {
      case "@opencode/plugin":
        return { url: "data:text/javascript,export const Plugin={define:x=>x}", shortCircuit: true };
      case "@opencode/plugin/rpc":
        return { url: "data:text/javascript,export const Rpc={define:x=>x}", shortCircuit: true };
      default:
        return nextResolve(specifier, context);
    }
  },
});
const { default: plugin } = await import("../index.ts");
hooks.deregister();

const providerID = "opencode-go";
const modelID = "kimi-k3.2-flash";
const input = { providerID, modelID };
const key = "made-fake-credential-not-for-output";
const official = "https://opencode.ai/inference/go/openai/v1";
const endpoint = "https://opencode.ai/inference/go/v1/usage";
const resetsAt = "2026-12-29T23:00:00.000Z";

function fixture() {
  let read: ((input: unknown) => Promise<unknown>) | undefined;
  const provider = {
    id: providerID,
    integrationID: providerID,
    package: "@opencode/ai/providers/openai-compatible",
    settings: { baseURL: official },
  };
  const model = {
    id: modelID,
    providerID,
    enabled: true,
    package: "@opencode/ai/providers/openai-compatible",
    settings: { baseURL: official },
    variants: [{ id: "high", settings: { reasoningEffort: "high" } }],
  };
  let connection: unknown = { type: "env", name: "OPENCODE_API_KEY" };
  let credential = { type: "key", key };
  let activeReads = 0;
  const context = {
    provider: { get: async () => ({ data: provider }) },
    model: { list: async () => ({ data: [model] }) },
    integration: {
      connection: {
        async active() {
          activeReads += 1;
          return connection;
        },
        resolve: async () => credential,
      },
    },
    rpc: {
      async register(definition: { id: string }, handlers: { read: typeof read }) {
        assert.equal(definition.id, "made-provider-usage");
        read = handlers.read;
      },
    },
  };
  return {
    provider,
    model,
    context,
    get read() {
      assert.ok(read, "usage RPC did not register");
      return read;
    },
    activeReads: () => activeReads,
    setCredential: (type: string, next: string) => { credential = { type, key: next }; },
    disconnect: () => { connection = undefined; },
  };
}

test("Go usage uses the active key and only returns validated window fields", async (t) => {
  const f = fixture();
  const request = t.mock.method(globalThis, "fetch", async (url: Parameters<typeof fetch>[0], options?: Parameters<typeof fetch>[1]) => {
    assert.equal(url, endpoint);
    assert.equal(options?.method, "GET");
    assert.equal(options?.redirect, "error");
    assert.ok(options?.signal instanceof AbortSignal);
    assert.equal(new Headers(options?.headers).get("Authorization"), `Bearer ${key}`);
    return Response.json({
      usage: {
        rolling: { percent: 0, resetsAt, secret: key },
        weekly: { percent: 100, resetsAt: key },
        monthly: { percent: 104, resetsAt },
        private: key,
      },
      credentials: key,
    });
  });
  await plugin.setup(f.context);
  const output = await f.read(input);
  assert.deepEqual(output, { windows: {
    rolling: { percent: 0, resetsAt },
    weekly: { percent: 100 },
    monthly: { resetsAt },
  } });
  assert.equal(request.mock.calls.length, 1);
  assert.equal(f.activeReads(), 2);
  assert.ok(!JSON.stringify(output).includes(key));
});

test("unrelated providers, overridden endpoints and OAuth do not yield a read", async (t) => {
  const f = fixture();
  const request = t.mock.method(globalThis, "fetch", async () => Response.json({}));
  await plugin.setup(f.context);
  assert.deepEqual(await f.read({ providerID: "another-provider" }), {});
  assert.equal(f.activeReads(), 0);
  f.provider.settings.baseURL = "https://different.example/inference/go/openai/v1";
  assert.deepEqual(await f.read(input), {});
  assert.equal(f.activeReads(), 0);
  f.provider.settings.baseURL = official;
  assert.deepEqual(await f.read({ providerID }), {});
  assert.deepEqual(await f.read({ providerID, modelID: "unavailable" }), {});
  f.model.settings.baseURL = "https://different.example/inference/go/openai/v1";
  assert.deepEqual(await f.read(input), {});
  assert.equal(f.activeReads(), 0);
  f.model.settings.baseURL = official;
  f.setCredential("oauth", "FAKE_ACCESS");
  assert.deepEqual(await f.read(input), {});
  f.disconnect();
  assert.deepEqual(await f.read(input), {});
  assert.equal(request.mock.calls.length, 0);
});

test("an in-flight result is discarded when credentials change", async (t) => {
  const f = fixture();
  t.mock.method(globalThis, "fetch", async () => {
    f.setCredential("key", "FAKE_NEW_ACCOUNT");
    return Response.json({ usage: { monthly: { percent: 40, resetsAt } } });
  });
  await plugin.setup(f.context);
  assert.deepEqual(await f.read(input), {});
});

test("HTTP failures and oversized responses are unavailable", async (t) => {
  const f = fixture();
  let response = new Response("private failure", { status: 403 });
  t.mock.method(globalThis, "fetch", async () => response);
  await plugin.setup(f.context);
  assert.deepEqual(await f.read(input), {});
  response = Response.json({ usage: { rolling: { percent: 20, resetsAt } }, pad: "x".repeat(32_768) });
  assert.deepEqual(await f.read(input), {});
});
