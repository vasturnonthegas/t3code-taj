// @effect-diagnostics nodeBuiltinImport:off - plain Node script.
/**
 * Regenerates the chat model goldens (crate tests/fixtures and src/t3_mcp_tools.json):
 *   node apps/web/scripts/export-chat-golden.ts
 * Formats with `vp fmt` so the commit hook leaves regenerated fixtures byte-identical.
 */
import * as NodeChildProcess from "node:child_process";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

import { createServer } from "vite";

import type * as Golden from "./export-chat-golden/golden.ts";

const webRoot = NodePath.dirname(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)));
const crateDir = NodePath.resolve(webRoot, "../desktop-gpui/crates/t3_chat_model");
const server = await createServer({
  root: webRoot,
  logLevel: "error",
  appType: "custom",
  server: { middlewareMode: true, hmr: false, ws: false },
});
try {
  const golden = (await server.ssrLoadModule(
    "/scripts/export-chat-golden/golden.ts",
  )) as typeof Golden;
  const names = golden.exportGolden(crateDir);
  const written = [
    NodePath.join(crateDir, "src", "t3_mcp_tools.json"),
    ...names.map((name) => NodePath.join(crateDir, "tests", "fixtures", `${name}.json`)),
  ];
  const format = NodeChildProcess.spawnSync("vp", ["fmt", ...written], { stdio: "inherit" });
  if (format.status !== 0) throw new Error("vp fmt failed on the written fixtures");
  console.log(`[export-chat-golden] wrote ${names.length} fixtures: ${names.join(", ")}`);
} finally {
  await server.close();
}
