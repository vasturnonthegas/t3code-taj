import * as NodeRuntime from "@effect/platform-node/NodeRuntime";
import * as NodeServices from "@effect/platform-node/NodeServices";
import * as C from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Equal from "effect/Equal";
import * as FileSystem from "effect/FileSystem";
import * as JsonSchema from "effect/JsonSchema";
import * as Path from "effect/Path";
import * as Predicate from "effect/Predicate";
import * as Schema from "effect/Schema";
import * as SchemaAST from "effect/SchemaAST";
import { Command } from "effect/cli";
import * as RpcSchema from "effect/rpc/RpcSchema";
import { samplePatchStates, samples } from "./samples.ts";
import { withValueInventory } from "./value-inventory.ts";

type WireCodec = Schema.Codec<unknown, unknown>;
const parsedJsonSources = new Set<Schema.Top>([
  C.OrchestrationV2ShellStreamItem.from,
  C.OrchestrationV2ThreadStreamItem.from,
  C.ServerSettingsUpdateResult.from,
]);

// decodeTo exposes both schemas. Strip exactly the outer link from these
// opt-in codecs; toType would also strip nested DateTime and compatibility codecs.
function expandedTarget(raw: Schema.Top): WireCodec | undefined {
  if ("from" in raw && Schema.isSchema(raw.from) && parsedJsonSources.has(raw.from)) {
    if (!("to" in raw) || !Schema.isSchema(raw.to)) throw new Error("Missing decodeTo target");
    return Schema.make<WireCodec>(raw.to.ast);
  }
  return undefined;
}

const threadMembers = C.OrchestrationV2ThreadStreamItem.to.schema.members;
const future = threadMembers.find((m) => "to" in m && m.to.fields.kind.literal === "unknown-event");
if (!future || !("from" in future)) throw new Error("Missing decode-only future thread event");
const knownThreadMembers = threadMembers.filter((m) => m !== future);
const isTextDelta = (m: (typeof threadMembers)[number]) =>
  "fields" in m && m.fields.kind.literal === "text-delta";
const textDelta = Schema.Union(knownThreadMembers.filter(isTextDelta));
// Effect's unknown-event filter is executable, not JSON Schema. Preserve its
// closed known tags: a malformed known event must not retry as a future event.
function futureTag(
  members: ReadonlyArray<{
    fields: { type: { literal: string } | { literals: readonly string[] } };
  }>,
) {
  const known = members.flatMap(({ fields: { type } }) =>
    "literal" in type ? [type.literal] : type.literals,
  );
  return Schema.String.check(
    Schema.makeFilter((tag) => !known.includes(tag), {
      toJsonSchema: () => ({ not: { enum: known } }),
    }),
  );
}
const extras = [Schema.Record(Schema.String, Schema.Unknown)] as const;
const futureEventWire = future.from.mapFields((fields) => ({
  ...fields,
  event: Schema.Union([
    Schema.StructWithRest(
      Schema.Struct({
        ...fields.event.fields,
        type: futureTag(C.OrchestrationV2DomainEvent.members),
      }),
      extras,
    ),
    Schema.StructWithRest(
      Schema.Struct({
        type: Schema.Literal("turn-item.updated"),
        payload: Schema.StructWithRest(
          Schema.Struct({ type: futureTag(C.OrchestrationV2TurnItem.members) }),
          extras,
        ),
      }),
      extras,
    ),
  ]),
}));
const threadWire = Schema.Union([
  ...knownThreadMembers.filter((m) => !isTextDelta(m)),
  textDelta,
  futureEventWire,
]);
// This tag exists only in the custom encoder's code, not in its decodeTo target.
// Hydration only adds keys derived from present ones, so the sparse record
// decodes as the encoded settings it was stripped from.
const sparseTag = "SparseServerSettings";
const sparseEnvelope = Schema.TaggedStruct(sparseTag, { settings: C.ServerSettings });
const settingsResult = Schema.Union([sparseEnvelope, C.ServerSettings]);
// The decoder commits to the envelope on this shape alone; a malformed sparse
// record must fail, not retry as full settings that ignore `_tag`.
const sparseDispatch = {
  type: "object",
  required: ["_tag", "settings"],
  properties: { _tag: { enum: [sparseTag] }, settings: { type: "object" } },
};
const decodeSettings = Schema.decodeEffect(Schema.toCodecJson(C.ServerSettings));
const encodeSettingsResult = Schema.encodeEffect(Schema.toCodecJson(C.ServerSettingsUpdateResult));
const decodeThreadItem = Schema.decodeEffect(Schema.toCodecJson(C.OrchestrationV2ThreadStreamItem));

// Optional and nullable members wrap the value type in a union with these.
const absent = (ast: SchemaAST.AST) => ast._tag === "Undefined" || ast._tag === "Null";
const present = (ast: SchemaAST.AST | undefined) =>
  ast?._tag === "Union" ? ast.types.filter((t) => !absent(t)) : ast ? [ast] : [];

// Forward-compatible unions end with a fallback whose discriminant is a string
// filtered to reject known values. JSON Schema loses that executable check;
// without it a malformed known variant decodes as the fallback once its other
// fields are ignored. Restore the exclusion on the filtered string itself.
function forwardCompatibleTags(root: Schema.Top) {
  const guards = new Map<SchemaAST.AST, { name: string; schema: JsonSchema.JsonSchema }>();
  Schema.toRepresentation(Schema.toCodecJson(root), {
    referencePolicy: ({ ast }) => {
      if (ast._tag !== "Union") return;
      const fallback = ast.types.at(-1);
      const preceding = ast.types.slice(0, -1);
      if (fallback?._tag !== "Objects") return;
      if (!preceding.length || !preceding.every((m) => m._tag === "Objects")) return;
      for (const property of fallback.propertySignatures) {
        const [tag, ...rest] = present(property.type);
        if (rest.length || tag?._tag !== "String" || !tag.checks) continue;
        // The discriminant is a string literal on every preceding member.
        const literals = preceding.map((member) =>
          present(member.propertySignatures.find((p) => p.name === property.name)?.type),
        );
        const isDiscriminant = literals.every(
          (types) =>
            types.length > 0 &&
            types.every((t) => t._tag === "Literal" && typeof t.literal === "string"),
        );
        if (!isDiscriminant) continue;
        const accepts = Schema.is(Schema.make(tag));
        const excluded = new Set<string>();
        for (const literal of literals.flat()) {
          if (literal._tag !== "Literal" || typeof literal.literal !== "string") continue;
          if (!accepts(literal.literal)) excluded.add(literal.literal);
        }
        if (excluded.size && !guards.has(tag)) {
          guards.set(tag, {
            name: `ForwardCompatibleTag${guards.size + 1}`,
            schema: { type: "string", not: { enum: [...excluded] } },
          });
        }
      }
    },
  });
  return guards;
}

const expandedSamples = Effect.fn("gpui.contracts.expandedSamples")(function* (
  key: string,
  raw: WireCodec,
  inner: WireCodec,
) {
  const members =
    raw === C.OrchestrationV2ShellStreamItem
      ? C.OrchestrationV2ShellStreamItemBase.members
      : raw === C.OrchestrationV2ThreadStreamItem
        ? knownThreadMembers
        : [inner];
  const innerBodies: Schema.Json[] = [];
  const outerBodies: Schema.Json[] = [];
  const innerJson = Schema.toCodecJson(inner);
  const outerJson = Schema.toCodecJson(raw);
  const decodeInner = Schema.decodeEffect(innerJson);
  const encodeInner = Schema.encodeEffect(innerJson);
  const encodeOuter = Schema.encodeEffect(outerJson);
  for (const [i, member] of members.entries()) {
    const batch = yield* samples(`${key}:${i}`, member, "expanded");
    // Page arbitraries often draw empty row arrays at these small sizes.
    if (members.length === 1 && raw !== C.ServerSettingsUpdateResult) {
      batch.push(...(yield* samples(key, member, "expanded")));
    }
    for (const body of batch) {
      const value = yield* decodeInner(body);
      const expanded = yield* encodeInner(value);
      const outer = yield* encodeOuter(value);
      if (!Equal.equals(outer, expanded))
        return yield* Effect.die(`Expanded codec mismatch: ${key}`);
      innerBodies.push(expanded);
      outerBodies.push(outer);
    }
  }
  return { innerBodies, outerBodies };
});

export const generate = Effect.fn("gpui.contracts.generate")(function* () {
  const fs = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const root = yield* path.fromFileUrl(new URL("../", import.meta.url));
  const write = (file: string, value: unknown) =>
    fs.writeFileString(path.join(root, file), `${JSON.stringify(value, null, 2)}\n`);
  const methods: Record<string, boolean> = {};
  const fields: Record<string, Schema.Top> = {};
  const corpus: Record<string, ReadonlyArray<Schema.Json>> = {};
  const names = new Map<SchemaAST.AST, string>();
  const exportNames = new Map<Schema.Top, string>();
  for (const [name, candidate] of Object.entries(C)) {
    if (!Schema.isSchema(candidate)) continue;
    exportNames.set(candidate, name);
    const ast = Schema.toEncoded(Schema.toCodecJson(candidate)).ast;
    if (["Objects", "Union", "Arrays", "Suspend"].includes(ast._tag) && !names.has(ast)) {
      names.set(ast, name);
    }
  }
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
      const inner = expandedTarget(raw);
      if (inner) {
        const isSettings = raw === C.ServerSettingsUpdateResult;
        const expanded = isSettings ? C.ServerSettings : inner;
        const name = isSettings ? "ServerSettings" : exportNames.get(raw);
        if (!name) throw new Error(`Missing contract name: ${key}`);
        fields[name] = Schema.toEncoded(
          Schema.toCodecJson(raw === C.OrchestrationV2ThreadStreamItem ? threadWire : expanded),
        );
        names.set(Schema.toCodecJson(fields[name]).ast, name);
        fields[key] = isSettings
          ? Schema.toEncoded(Schema.toCodecJson(settingsResult))
          : fields[name];
        const { innerBodies, outerBodies } = yield* expandedSamples(key, raw, expanded);
        corpus[name] ??= innerBodies;
        corpus[key] = outerBodies;
        if (isSettings) {
          fields.SparseServerSettingsEnvelope = Schema.toEncoded(
            Schema.toCodecJson(sparseEnvelope),
          );
          names.set(fields.SparseServerSettingsEnvelope.ast, "SparseServerSettingsEnvelope");
          corpus.SparseServerSettingsEnvelope = yield* Effect.forEach(innerBodies, (body) =>
            decodeSettings(body).pipe(
              Effect.flatMap((settings) =>
                encodeSettingsResult({
                  ...settings,
                  sparseWire: true,
                }),
              ),
            ),
          );
          corpus[key] = [...outerBodies, ...corpus.SparseServerSettingsEnvelope];
        }
      } else {
        fields[key] = Schema.toEncoded(Schema.toCodecJson(raw));
        corpus[key] =
          key === "server.updateSettings.payload"
            ? yield* samplePatchStates(raw)
            : yield* samples(key, raw);
      }
    }
  }
  // Test nested contract families directly, not just when drawn inside an RPC.
  for (const [key, raw] of Object.entries({
    BigInt: Schema.BigInt.check(Schema.isGreaterThanBigInt(9007199254740992n)),
    Bytes: Schema.Uint8Array,
    KeybindingWhenNode: C.KeybindingWhenNode,
    OrchestrationV2ShellSnapshot: C.OrchestrationV2ShellSnapshot,
    OrchestrationProjectShell: C.OrchestrationProjectShell,
    OrchestrationV2ThreadShellPatch: C.OrchestrationV2ThreadShellPatch,
    OrchestrationV2OlderSettledCount: C.OrchestrationV2OlderSettledCount,
    OrchestrationV2ThreadProjection: C.OrchestrationV2ThreadProjection,
    OrchestrationV2DomainEvent: C.OrchestrationV2DomainEvent,
    OrchestrationV2ThreadTextDelta: textDelta,
    OrchestrationV2UnknownThreadStreamEvent: futureEventWire,
  })) {
    fields[key] = Schema.toEncoded(Schema.toCodecJson(raw));
    names.set(Schema.toCodecJson(fields[key]).ast, key);
    if (raw === futureEventWire) {
      const bodies: Schema.Json[] = [];
      for (const [i, event] of futureEventWire.fields.event.members.entries()) {
        bodies.push(
          ...(yield* samples(
            `${key}:${i}`,
            futureEventWire.mapFields((fields) => ({ ...fields, event })),
          )),
        );
      }
      corpus[key] = bodies;
    } else {
      corpus[key] = yield* samples(key, raw);
    }
  }
  // A future server's event is decode-only today. Its encoded source, not the
  // local "unknown-event" surrogate (whose encoder is forbidden), is on the wire.
  for (const body of corpus.OrchestrationV2UnknownThreadStreamEvent!) {
    const item = yield* decodeThreadItem(body);
    if (item.kind !== "unknown-event") return yield* Effect.die("Expected unknown thread event");
  }
  const slots = Schema.Struct(fields);
  const guards = forwardCompatibleTags(slots);
  const { schema, definitions } = JsonSchema.toDocumentDraft07(
    Schema.toJsonSchemaDocument(slots, {
      referencePolicy: ({ ast, identifier }) =>
        guards.get(ast)?.name ?? names.get(ast) ?? identifier,
      onExcessProperty: "error",
    }),
  );
  for (const { name, schema: guard } of guards.values()) {
    if (!definitions[name]) throw new Error(`Missing forward-compatible tag: ${name}`);
    definitions[name] = { ...definitions[name], ...guard };
  }
  // This fallback's tag filter runs *after* trimming, so it isn't on the
  // encoded AST. Preserve the exclusions from the actual contract predicate.
  const attachment = definitions.ChatUnknownAttachment?.properties;
  if (!Predicate.isObject(attachment) || !Predicate.isObject(attachment.type))
    return yield* Effect.die("Missing unknown attachment discriminator");
  const acceptsAttachment = Schema.is(C.ChatUnknownAttachment.fields.type);
  const excludedAttachments = C.ChatAttachment.members.flatMap(({ fields: { type } }) =>
    "literal" in type && !acceptsAttachment(type.literal) ? [type.literal] : [],
  );
  if (excludedAttachments.length) attachment.type.not = { enum: excludedAttachments };
  const properties = schema.properties as Record<string, JsonSchema.JsonSchema>;
  const settingsKey = "server.updateSettings.success";
  const [envelope, legacy, ...extra] = (properties[settingsKey]?.anyOf ??
    []) as JsonSchema.JsonSchema[];
  if (!envelope || !legacy || extra.length) return yield* Effect.die("Unexpected settings result");
  // oxlint-disable-next-line unicorn/no-thenable -- JSON Schema's conditional keyword, never awaited.
  properties[settingsKey] = { if: sparseDispatch, then: envelope, else: legacy };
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
