import * as C from "@t3tools/contracts";
import * as Arbitrary from "effect/Arbitrary";
import * as Effect from "effect/Effect";
import * as Equal from "effect/Equal";
import * as Predicate from "effect/Predicate";
import * as Result from "effect/Result";
import * as Schema from "effect/Schema";

// These URL checks contain unsupported regex flags/lookaheads. Constrain only
// the affected field of the arbitrary; always encode with the original codec.
const samplingSchemas: Readonly<Record<string, Schema.Top>> = {
  "server.checkOtlpEndpoint.payload": C.OtlpEndpointCheckInput.mapFields((fields) => ({
    ...fields,
    url: Schema.TemplateLiteral(["https://example.test/", Schema.Int]),
  })),
  "assets.createUrl.success": C.AssetCreateUrlResult.mapFields((fields) => ({
    ...fields,
    relativeUrl: Schema.TemplateLiteral(["/api/assets/sample/", Schema.Int, ".txt"]),
  })),
  "attachments.createUploadUrl.success": C.AttachmentCreateUploadUrlResult.mapFields((fields) => ({
    ...fields,
    relativeUrl: Schema.TemplateLiteral(["/api/attachments/upload/", Schema.Int]),
  })),
  "mcpGateway.signIn.start.success": C.McpGatewaySignInStartResult.mapFields((fields) => ({
    ...fields,
    authorizationUrl: Schema.TemplateLiteral(["https://example.test/authorize/", Schema.Int]),
  })),
};

// JS strings may contain lone UTF-16 surrogates, which have no Rust String
// representation. Revalidate a scalar-string candidate, never edit a golden
// after its final encode.
function scalarStrings(value: Schema.Json): Schema.Json {
  if (typeof value === "string") return value.toWellFormed();
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(scalarStrings);
  return Object.fromEntries(
    Object.entries(value).map(([key, child]) => [key.toWellFormed(), scalarStrings(child)]),
  );
}

const encodeSample = Effect.fn("gpui.contracts.encodeSample")(function* (
  codec: Schema.Codec<unknown, Schema.Json>,
  candidate: unknown,
) {
  const body = yield* Schema.encodeEffect(codec)(candidate);
  const scalar = scalarStrings(body);
  if (Equal.equals(body, scalar)) return body;
  const decoded = yield* Schema.decodeEffect(codec)(scalar);
  return yield* Schema.encodeEffect(codec)(decoded);
});

export const samples = Effect.fn("gpui.contracts.samples")(function* (
  key: string,
  raw: Schema.Codec<unknown, unknown>,
  mode?: "expanded",
) {
  const codec = Schema.toCodecJson(raw);
  const arbitrary = Arbitrary.schema(samplingSchemas[key] ?? raw);
  const fixtures: Schema.Json[] = [];
  for (const [attempt, size] of [3, 1, 5, 0, 10, 2, 6, 3].entries()) {
    const candidates = yield* Effect.result(
      Arbitrary.sampleEffect(arbitrary, {
        seed: `${key}:${attempt}`,
        count: 3,
        size,
        maxDiscards: 50,
      }),
    );
    if (Result.isFailure(candidates)) continue;
    for (const candidate of candidates.success) {
      let value = candidate;
      if (mode && Predicate.isObject(candidate)) {
        const {
          compactShell: _shell,
          idTable: _ids,
          sparseWire: _settings,
          ...expanded
        } = candidate;
        value = expanded;
      }
      const encoded = yield* Effect.result(encodeSample(codec, value));
      if (Result.isSuccess(encoded)) fixtures.push(encoded.success);
      if (fixtures.length === 3) return fixtures;
    }
  }
  return yield* Effect.die(`No three encodable samples for ${key}`);
});

export const samplePatchStates = Effect.fn("gpui.contracts.samplePatchStates")(function* (
  raw: Schema.Codec<unknown, unknown>,
) {
  const codec = Schema.toCodecJson(raw);
  const candidates = yield* Arbitrary.sampleEffect(Arbitrary.schema(raw), {
    seed: "tri-state",
    count: 96,
    size: 3,
    maxDiscards: 300,
  });
  const states = new Map<string, Schema.Json>();
  for (const candidate of candidates) {
    const body = yield* encodeSample(codec, candidate);
    if (typeof body !== "object" || body === null || !("patch" in body)) continue;
    const patch = body.patch;
    if (typeof patch !== "object" || patch === null || Array.isArray(patch)) continue;
    const state = !("defaultModelSelection" in patch)
      ? "missing"
      : patch.defaultModelSelection === null
        ? "null"
        : "present";
    if (!states.has(state)) states.set(state, body);
    if (states.size === 3) return Array.from(states.values());
  }
  return yield* Effect.die("No golden for each of the three settings patch states");
});
