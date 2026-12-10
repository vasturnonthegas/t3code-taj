import * as NodeRuntime from "@effect/platform-node/NodeRuntime";
import * as NodeServices from "@effect/platform-node/NodeServices";
import { WsRpcGroup } from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as JsonSchema from "effect/JsonSchema";
import * as Path from "effect/Path";
import * as Schema from "effect/Schema";
import { Command } from "effect/cli";
import * as RpcSchema from "effect/rpc/RpcSchema";
import { samples } from "./samples.ts";

const pretty = (value: unknown) => `${JSON.stringify(value, null, 2)}\n`;

export const generate = Effect.fn("contractSpike.generate")(function* () {
  const fs = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const root = yield* path.fromFileUrl(new URL("../", import.meta.url));
  yield* fs.makeDirectory(path.join(root, "golden"), { recursive: true });
  for (const [method, examples] of Object.entries(samples)) {
    const rpc = WsRpcGroup.requests.get(method);
    if (!rpc) return yield* Effect.die(`No RPC registered as ${method}`);
    const stream = RpcSchema.isStreamSchema(rpc.successSchema) ? rpc.successSchema : undefined;
    const schemas = {
      payload: rpc.payloadSchema,
      success: stream?.success ?? rpc.successSchema,
      error: stream?.error ?? rpc.errorSchema,
    };
    const directory = path.join(root, "schema", method);
    yield* fs.makeDirectory(directory, { recursive: true });
    const fixtures: Record<string, ReadonlyArray<Schema.Json>> = {};
    for (const slot of ["payload", "success", "error"] as const) {
      const codec = Schema.toCodecJson(schemas[slot]);
      const { schema, definitions } = JsonSchema.toDocumentDraft07(
        Schema.toJsonSchemaDocument(Schema.toEncoded(codec)),
      );
      const document = {
        $schema: JsonSchema.META_SCHEMA_URI_DRAFT_07,
        ...schema,
        title: "Wire",
        definitions,
      };
      yield* fs.writeFileString(path.join(directory, `${slot}.json`), pretty(document));
      fixtures[slot] = yield* Effect.forEach(examples[slot] as ReadonlyArray<unknown>, (sample) =>
        Schema.encodeUnknownEffect(codec, { onExcessProperty: "error" })(sample),
      );
    }
    yield* fs.writeFileString(path.join(root, "golden", `${method}.json`), pretty(fixtures));
  }
});

if (import.meta.main) {
  Command.run(Command.make("generate", {}, generate), { version: "0.0.0" }).pipe(
    Effect.provide(NodeServices.layer),
    NodeRuntime.runMain,
  );
}
