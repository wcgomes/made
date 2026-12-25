/**
 * OpenCode v2 TUI entrypoint for Made.
 *
 * OpenCode supplies `@opencode/plugin/tui` and `solid-js` at runtime and loads
 * this file from the app-owned plugin package directory. The testable bridge
 * implementation lives in src/integration.ts and has no OpenCode imports.
 */

import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Plugin } from "@opencode/plugin/tui";
import { createEffect } from "solid-js";
import { createIntegration, type TuiPluginContext } from "./src/integration.ts";

/** Only the desktop build of Made adds the skill to this package. */
function browserSkill(): string | undefined {
  try {
    const path = fileURLToPath(new URL("./skills/made-browser/SKILL.md", import.meta.url));
    return existsSync(path) ? path : undefined;
  } catch {
    return undefined;
  }
}

export default Plugin.define({
  id: "made.opencode.bridge",
  setup(context) {
    return createIntegration(
      context as TuiPluginContext,
      createEffect,
      {},
      { browserSkill: browserSkill() },
    );
  },
});
