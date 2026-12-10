import * as C from "@t3tools/contracts";
import * as Arbitrary from "effect/Arbitrary";
import * as Effect from "effect/Effect";
import * as Result from "effect/Result";
import * as Schema from "effect/Schema";

// These URL checks contain unsupported regex flags/lookaheads. Constrain only
// the affected field of the arbitrary; always encode with the original codec.
const samplingSchemas: Readonly<Record<string, Schema.Top>> = {
  "server.checkOtlpEndpoint.payload": C.OtlpEndpointCheckInput.mapFields((fields) => ({
    ...fields,
    url: Schema.Literals(["https://example.test", "http://localhost:4318"]),
  })),
  "assets.createUrl.success": C.AssetCreateUrlResult.mapFields((fields) => ({
    ...fields,
    relativeUrl: Schema.Literal("/api/assets/sample/file.txt"),
  })),
  "attachments.createUploadUrl.success": C.AttachmentCreateUploadUrlResult.mapFields((fields) => ({
    ...fields,
    relativeUrl: Schema.Literal("/api/attachments/upload/sample"),
  })),
  "mcpGateway.signIn.start.success": C.McpGatewaySignInStartResult.mapFields((fields) => ({
    ...fields,
    authorizationUrl: Schema.Literal("https://example.test/authorize"),
  })),
};

export const samples = Effect.fn("gpui.contracts.samples")(function* (
  key: string,
  raw: Schema.Codec<unknown, unknown>,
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
      const encoded = yield* Effect.result(Schema.encodeUnknownEffect(codec)(candidate));
      if (Result.isSuccess(encoded)) fixtures.push(encoded.success);
      if (fixtures.length === 3) return fixtures;
    }
  }
  return yield* Effect.die(`No three encodable samples for ${key}`);
});
