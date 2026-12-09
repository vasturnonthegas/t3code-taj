// Emits serde Rust for Tern's `t3_protocol` crate: `node packages/contracts/scripts/gen-rust.ts`.
// Compact codecs (`withRecordIdTable`, `withCompactShellWire`) are opt-in on the socket, so
// the generator emits the plain shape they wrap.
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

import { emitDef, HEADER } from "./gen-rust/emit.ts";
import { type ExportName, isSchemaLike, Model, type SchemaLike } from "./gen-rust/model.ts";
import { moduleName, pascalCase } from "./gen-rust/names.ts";

const RPC_ROOTS = [
  "subscribeServerConfig",
  "server.getConfig",
  "server.probe",
  "server.getSettings",
  "server.updateSettings",
  "orchestration.subscribeShell",
  "orchestration.subscribeThread",
  "orchestration.dispatchCommand",
  "orchestration.subscribeCommandOutput",
];

const TYPE_ROOTS = [
  "AuthAccessTokenResult",
  "AuthTokenExchangeRequest",
  "AuthWebSocketTicketResult",
  "DesktopBackendBootstrap",
  "ExecutionEnvironmentDescriptor",
  "OrchestrationV2Command",
  "OrchestrationV2ProjectedTurnItem",
  "OrchestrationV2ShellSnapshot",
  "OrchestrationV2ThreadProjection",
  "OrchestrationV2ThreadShell",
  "OrchestrationV2ThreadStreamItem",
  "OrchestrationV2TurnItem",
  "OrchestratorMcpCapabilitiesResult",
  "ProviderInstanceConfig",
  "ServerProvider",
  "ServerSettings",
];

const HTTP_ROUTES = [
  {
    marker: "EnvironmentDescriptor",
    method: "GET",
    path: "/.well-known/t3/environment",
    request: undefined,
    success: "ExecutionEnvironmentDescriptor",
  },
  {
    marker: "OAuthToken",
    method: "POST",
    path: "/oauth/token",
    request: "AuthTokenExchangeRequest",
    success: "AuthAccessTokenResult",
  },
  {
    marker: "WebSocketTicket",
    method: "POST",
    path: "/api/auth/websocket-ticket",
    request: undefined,
    success: "AuthWebSocketTicketResult",
  },
] as const;

const here = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const contractsSrc = NodePath.join(here, "..", "src");
const outDir = NodePath.join(here, "../../../apps/desktop-gpui/crates/t3_protocol/src/generated");

interface RpcLike {
  readonly payloadSchema: SchemaLike;
  readonly successSchema: SchemaLike & {
    readonly success?: SchemaLike;
    readonly error?: SchemaLike;
  };
  readonly errorSchema: SchemaLike;
}

const isStreamSchema = (schema: object) =>
  Object.getOwnPropertyNames(schema).some((key) => key.endsWith("RpcSchema/StreamSchema"));

const loadExports = async () => {
  const files = NodeFS.readdirSync(contractsSrc)
    .filter((file) => file.endsWith(".ts") && !file.endsWith(".test.ts") && file !== "index.ts")
    .sort();
  const bySchema = new Map<object, ExportName>();
  const byName = new Map<string, SchemaLike>();
  const astCounts = new Map<object, Array<ExportName>>();
  const modules = new Map<string, Record<string, unknown>>();
  for (const file of files) {
    const path = NodePath.join(contractsSrc, file);
    const source = NodeFS.readFileSync(path, "utf8");
    const mod: Record<string, unknown> = await import(NodeURL.pathToFileURL(path).href);
    modules.set(file, mod);
    const declared = [...source.matchAll(/^export (?:const|class) ([A-Za-z0-9_]+)/gm)].map(
      (match) => match[1]!,
    );
    for (const name of declared) {
      const value = mod[name];
      if (!isSchemaLike(value) || bySchema.has(value)) continue;
      const entry = { name, module: moduleName(file) };
      bySchema.set(value, entry);
      byName.set(name, value);
      astCounts.set(value.ast, [...(astCounts.get(value.ast) ?? []), entry]);
    }
  }
  const byAst = new Map<SchemaLike["ast"], ExportName>();
  for (const [ast, names] of astCounts) {
    if (names.length === 1) byAst.set(ast as SchemaLike["ast"], names[0]!);
  }
  return { bySchema, byAst, byName, modules };
};

const main = async () => {
  const { bySchema, byAst, byName, modules } = await loadExports();
  const model = new Model(bySchema, byAst);
  const rpcModule = modules.get("rpc.ts");
  const group = rpcModule?.["WsRpcGroup"] as
    | { readonly requests: ReadonlyMap<string, RpcLike> }
    | undefined;
  if (group === undefined) throw new Error("WsRpcGroup not found in rpc.ts");

  const typeRoot = (name: string) => {
    const schema = byName.get(name);
    if (schema === undefined) throw new Error(`Root type ${name} is not an exported schema`);
    return model.resolveRoot(schema, bySchema.get(schema)!);
  };
  for (const name of TYPE_ROOTS) typeRoot(name);

  const methods: Array<string> = [];
  for (const tag of RPC_ROOTS) {
    const rpc = group.requests.get(tag);
    if (rpc === undefined) throw new Error(`RPC ${tag} is not in WsRpcGroup`);
    const marker = pascalCase(tag);
    const hint = (suffix: string) => ({ name: `${marker}${suffix}`, module: "rpc" });
    const stream = isStreamSchema(rpc.successSchema);
    const success = stream ? rpc.successSchema.success! : rpc.successSchema;
    const errors = [rpc.errorSchema, ...(stream ? [rpc.successSchema.error!] : [])].filter(
      (schema) => schema.ast._tag !== "Never",
    );
    const payloadTy = model.resolveRoot(rpc.payloadSchema, hint("Payload"));
    const successTy = model.resolveRoot(success, hint("Success"));
    const errorTy =
      errors.length === 0
        ? "crate::Never"
        : errors.length === 1
          ? model.resolveRoot(errors[0]!, hint("Error"))
          : (() => {
              throw new Error(`${tag}: both RPC and stream errors are set`);
            })();
    methods.push(
      [
        `pub struct ${marker};`,
        `impl crate::Rpc for ${marker} {`,
        `    const TAG: &'static str = ${JSON.stringify(tag)};`,
        `    const IS_STREAM: bool = ${stream};`,
        `    type Payload = ${payloadTy};`,
        `    type Success = ${successTy};`,
        `    type Error = ${errorTy};`,
        "}",
      ].join("\n"),
    );
  }
  for (const route of HTTP_ROUTES) {
    const request = route.request === undefined ? "()" : typeRoot(route.request);
    methods.push(
      [
        `pub struct ${route.marker};`,
        `impl crate::HttpRoute for ${route.marker} {`,
        `    const METHOD: &'static str = ${JSON.stringify(route.method)};`,
        `    const PATH: &'static str = ${JSON.stringify(route.path)};`,
        `    type Request = ${request};`,
        `    type Success = ${typeRoot(route.success)};`,
        "}",
      ].join("\n"),
    );
  }

  model.dedupe();
  const byModule = new Map<string, Array<string>>();
  const helpersByModule = new Map<string, Set<string>>();
  for (const def of [...model.defs.values()].sort((a, b) => a.name.localeCompare(b.name))) {
    const helpers = helpersByModule.get(def.module) ?? new Set<string>();
    helpersByModule.set(def.module, helpers);
    byModule.set(def.module, [...(byModule.get(def.module) ?? []), emitDef(def, helpers).code]);
  }
  const moduleNames = [...byModule.keys()].sort();
  const qualify = (code: string) =>
    code.replace(/(?<![:\w])([A-Z][A-Za-z0-9]*)\b/g, (match: string, name: string) =>
      model.defs.has(name) ? `super::${name}` : match,
    );

  NodeFS.rmSync(outDir, { recursive: true, force: true });
  NodeFS.mkdirSync(outDir, { recursive: true });
  const files: Array<string> = [];
  const write = (name: string, body: string) => {
    const path = NodePath.join(outDir, name);
    NodeFS.writeFileSync(path, `${HEADER}\n\n${body}\n`);
    files.push(path);
  };
  for (const name of moduleNames) {
    const helpers = [...helpersByModule.get(name)!].sort();
    const check =
      helpers.length === 0
        ? []
        : [
            `#[cfg(test)]\n#[test]\nfn decoding_defaults_parse() {\n${helpers.map((fn) => `    let _ = ${fn}();`).join("\n")}\n}`,
          ];
    write(
      `${name}.rs`,
      ["#[allow(unused_imports)]\nuse super::*;", ...byModule.get(name)!, ...check].join("\n\n"),
    );
  }
  write("methods.rs", methods.map((code) => qualify(model.canonical(code))).join("\n\n"));
  write(
    "mod.rs",
    [
      "#![allow(clippy::large_enum_variant, clippy::enum_variant_names, clippy::upper_case_acronyms)]",
      ...moduleNames.map((name) => `mod ${name};`),
      "pub mod methods;",
      ...moduleNames.map((name) => `pub use ${name}::*;`),
    ].join("\n"),
  );

  const rustfmt = NodeChildProcess.spawnSync("rustfmt", ["--edition", "2024", ...files], {
    stdio: "inherit",
  });
  if (rustfmt.status !== 0) {
    console.warn("rustfmt failed or is missing; run `cargo fmt` in apps/desktop-gpui.");
  }
  console.log(`Wrote ${model.defs.size} types in ${moduleNames.length} modules to ${outDir}`);
  for (const note of model.notes) console.log(`note: ${note}`);
};

await main();
