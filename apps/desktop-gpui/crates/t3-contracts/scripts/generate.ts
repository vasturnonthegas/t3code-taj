import * as NodeRuntime from "@effect/platform-node/NodeRuntime";
import * as NodeServices from "@effect/platform-node/NodeServices";
import * as C from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as JsonSchema from "effect/JsonSchema";
import * as Path from "effect/Path";
import * as Schema from "effect/Schema";
import * as SchemaAST from "effect/SchemaAST";
import { Command } from "effect/cli";
import * as RpcSchema from "effect/rpc/RpcSchema";
import { samplePatchStates, samples } from "./samples.ts";
import { withValueInventory } from "./value-inventory.ts";

export const generate = Effect.fn("gpui.contracts.generate")(function* () {
  const fs = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const root = yield* path.fromFileUrl(new URL("../", import.meta.url));
  const write = (file: string, value: unknown) =>
    fs.writeFileString(path.join(root, file), `${JSON.stringify(value, null, 2)}\n`);
  const methods: Record<string, boolean> = {};
  const fields: Record<string, Schema.Top> = {};
  const corpus: Record<string, ReadonlyArray<Schema.Json>> = {};
  for (const [method, rpc] of Array.from(C.WsRpcGroup.requests).sort(([a], [b]) =>
    a < b ? -1 : a > b ? 1 : 0,
  )) {
    const stream = RpcSchema.isStreamSchema(rpc.successSchema) ? rpc.successSchema : undefined;
    methods[method] = stream !== undefined;
    for (const [slot, raw] of Object.entries({
      payload: rpc.payloadSchema,
      success: stream?.success ?? rpc.successSchema,
      error: stream?.error ?? rpc.errorSchema,
    })) {
      const key = `${method}.${slot}`;
      fields[key] = Schema.toEncoded(Schema.toCodecJson(raw));
      corpus[key] = yield* samples(key, raw);
      if (key === "server.updateSettings.payload") {
        corpus[key] = yield* samplePatchStates(raw);
      }
    }
  }
  // Exercise the transport codecs even though no current WS slot requires them.
  for (const [key, raw] of Object.entries({
    BigInt: Schema.BigInt.check(Schema.isGreaterThanBigInt(9007199254740992n)),
    Bytes: Schema.Uint8Array,
    KeybindingWhenNode: C.KeybindingWhenNode,
  })) {
    fields[key] = Schema.toEncoded(Schema.toCodecJson(raw));
    corpus[key] = yield* samples(key, raw);
  }

  const names = new Map<SchemaAST.AST, string>();
  for (const [name, candidate] of Object.entries(C)) {
    if (!Schema.isSchema(candidate)) continue;
    const ast = Schema.toEncoded(Schema.toCodecJson(candidate)).ast;
    if (["Objects", "Union", "Arrays", "Suspend"].includes(ast._tag) && !names.has(ast)) {
      names.set(ast, name);
    }
  }
  const { schema, definitions } = JsonSchema.toDocumentDraft07(
    Schema.toJsonSchemaDocument(Schema.Struct(fields), {
      referencePolicy: ({ ast, identifier }) => names.get(ast) ?? identifier,
      onExcessProperty: "error",
    }),
  );
  yield* write("schema/wire.json", {
    $schema: JsonSchema.META_SCHEMA_URI_DRAFT_07,
    ...schema,
    definitions,
  });
  yield* write("schema/methods.json", methods);
  yield* write("golden/bodies.json", corpus);
  const readme = path.join(root, "README.md");
  yield* fs.writeFileString(
    readme,
    withValueInventory(yield* fs.readFileString(readme), schema, definitions),
  );
});

if (import.meta.main) {
  Command.run(Command.make("regenerate", {}, generate), { version: "0.0.0" }).pipe(
    Effect.provide(NodeServices.layer),
    NodeRuntime.runMain,
  );
}
