// Keep OpenCode credentials inside its server. The Made client receives only
// the three public Go meters through this read-only RPC.

import { Plugin } from "@opencode/plugin";
import { Rpc } from "@opencode/plugin/rpc";

const GO = "opencode-go";
const GO_BASE = "https://opencode.ai/inference/go/openai/v1";
const MODEL_BASES = new Map([
  ["@opencode/ai/providers/openai-compatible", GO_BASE],
  ["@opencode/ai/providers/openai-compatible/responses", GO_BASE],
  ["@opencode/ai/providers/openai/responses", GO_BASE],
  ["@opencode/ai/providers/anthropic", "https://opencode.ai/inference/go/anthropic/v1"],
  ["@opencode/ai/providers/google/interactions", "https://opencode.ai/inference/go/google/v1beta"],
]);
const VARIANT_SETTINGS = new Set([
  "reasoningEffort", "reasoningSummary", "include", "thinking",
  "effort", "thinkingLevel", "thinkingSummaries",
]);
const GO_USAGE = "https://opencode.ai/inference/go/v1/usage";
const MAX_RESPONSE_BYTES = 16 * 1024;
const WINDOWS = ["rolling", "weekly", "monthly"] as const;

type Meter = { percent?: number; resetsAt?: string };
type Usage = { windows?: Partial<Record<(typeof WINDOWS)[number], Meter>> };

interface UsageContext {
  provider: { get(input: { providerID: string }): Promise<{ data: unknown }> };
  model: { list(): Promise<{ data: unknown }> };
  integration: {
    connection: {
      active(integration: string): Promise<unknown>;
      resolve(connection: unknown): Promise<unknown>;
    };
  };
  rpc: {
    register(definition: typeof Contract, handlers: {
      read(input: unknown, call?: { signal: AbortSignal }): Promise<Usage>;
    }): Promise<unknown>;
  };
}

const meter = {
  type: "object",
  properties: {
    percent: { type: "integer", minimum: 0, maximum: 100 },
    resetsAt: { type: "string" },
  },
  additionalProperties: false,
};

const Contract = Rpc.define({
  id: "made-provider-usage",
  events: {},
  methods: {
    read: {
      input: {
        type: "object",
        properties: { providerID: { type: "string" }, modelID: { type: "string" } },
        required: ["providerID"],
        additionalProperties: false,
      },
      output: {
        type: "object",
        properties: {
          windows: {
            type: "object",
            properties: { rolling: meter, weekly: meter, monthly: meter },
            additionalProperties: false,
          },
        },
        additionalProperties: false,
      },
      errors: {},
    },
  },
});

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function hasOverrides(value: Record<string, unknown>): boolean {
  return Object.keys(record(value.headers) ?? {}).length > 0
    || Object.keys(record(value.body) ?? {}).length > 0;
}

async function isGoModel(context: UsageContext, id: string): Promise<boolean> {
  const listing = (await context.model.list()).data;
  if (!Array.isArray(listing)) return false;
  const model = record(listing.find((value: unknown) => {
    const item = record(value);
    return item?.id === id && item.providerID === GO;
  }));
  if (!model || model.enabled !== true || hasOverrides(model)) return false;
  const settings = record(model.settings);
  const route = settings?.baseURL ?? GO_BASE;
  const pack = model.package ?? "@opencode/ai/providers/openai-compatible";
  if (typeof pack !== "string" || !MODEL_BASES.has(pack) || route !== MODEL_BASES.get(pack)) return false;
  if (Object.keys(settings ?? {}).some((key) => key !== "baseURL" && key !== "provider")) return false;
  if (settings?.provider !== undefined && settings.provider !== GO) return false;
  const variants = model.variants;
  return variants === undefined || (Array.isArray(variants) && variants.every((item) => {
    const variant = record(item);
    return variant && !hasOverrides(variant)
      && Object.keys(record(variant.settings) ?? {}).every((key) => VARIANT_SETTINGS.has(key));
  }));
}

async function activeGoKey(context: UsageContext, modelID: string): Promise<string | undefined> {
  const provider = record((await context.provider.get({ providerID: GO })).data);
  const settings = record(provider?.settings);
  if (provider?.id !== GO || provider.integrationID !== GO
    || (provider.canonical !== undefined && provider.canonical !== GO)
    || provider.package !== "@opencode/ai/providers/openai-compatible"
    || provider.activation === "disabled"
    || settings?.baseURL !== GO_BASE
    || Object.keys(settings).some((key) => key !== "baseURL")
    || hasOverrides(provider)
    || !await isGoModel(context, modelID)) {
    return undefined;
  }
  const connections = context.integration.connection;
  const active = await connections.active(GO);
  if (!active) return undefined;
  const credential = record(await connections.resolve(active));
  const key = credential?.key;
  return credential?.type === "key" && typeof key === "string" && /^[!-~]{1,4096}$/.test(key)
    ? key
    : undefined;
}

async function boundedJson(response: Response): Promise<unknown> {
  if (!response.ok || !response.body) {
    await response.body?.cancel();
    return undefined;
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let bytes = 0;
  let text = "";
  try {
    for (;;) {
      const next = await reader.read();
      if (next.done) return JSON.parse(text + decoder.decode()) as unknown;
      bytes += next.value.byteLength;
      if (bytes > MAX_RESPONSE_BYTES) {
        await reader.cancel();
        return undefined;
      }
      text += decoder.decode(next.value, { stream: true });
    }
  } finally {
    reader.releaseLock();
  }
}

function meters(value: unknown): Usage {
  const usage = record(record(value)?.usage);
  const windows: NonNullable<Usage["windows"]> = {};
  for (const name of WINDOWS) {
    const window = record(usage?.[name]);
    const percent = window?.percent;
    const meter: Meter = {};
    if (typeof percent === "number" && Number.isInteger(percent) && percent >= 0 && percent <= 100) {
      meter.percent = percent;
    }
    const reset = window?.resetsAt;
    if (typeof reset === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,3})?(?:Z|[+-]\d\d:\d\d)$/.test(reset)) {
      const time = Date.parse(reset);
      if (Number.isFinite(time)) meter.resetsAt = new Date(time).toISOString();
    }
    if (meter.percent !== undefined || meter.resetsAt !== undefined) windows[name] = meter;
  }
  return Object.keys(windows).length > 0 ? { windows } : {};
}

async function readUsage(context: UsageContext, input: unknown, requestSignal?: AbortSignal): Promise<Usage> {
  const said = record(input);
  const modelID = said?.modelID;
  if (said?.providerID !== GO || typeof modelID !== "string" || modelID.length === 0 || modelID.length > 256) return {};
  try {
    const timeout = AbortSignal.timeout(3500);
    const signal = requestSignal ? AbortSignal.any([requestSignal, timeout]) : timeout;
    const key = await activeGoKey(context, modelID);
    if (!key || signal.aborted) return {};
    const response = await fetch(GO_USAGE, {
      method: "GET",
      headers: { Authorization: `Bearer ${key}` },
      redirect: "error",
      signal,
    });
    const usage = meters(await boundedJson(response));
    // Drop an older response if the provider or its active key changed.
    if (!usage.windows || signal.aborted) return {};
    const current = await activeGoKey(context, modelID);
    if (signal.aborted || current !== key) return {};
    return usage;
  } catch {
    return {};
  }
}

export default Plugin.define({
  id: "made.opencode.server",
  async setup(context) {
    const server = context as UsageContext;
    if (typeof server?.rpc?.register !== "function") return;
    await server.rpc.register(Contract, {
      read: (input, call) => readUsage(server, input, call?.signal),
    });
  },
});
