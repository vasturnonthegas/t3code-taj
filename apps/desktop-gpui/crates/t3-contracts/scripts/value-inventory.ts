import type * as JsonSchema from "effect/JsonSchema";
import * as Predicate from "effect/Predicate";

const marker = "<!-- generated Value inventory -->";

// Report the introducing slot/definition rather than expanding its references:
// expansion would duplicate shared types and never terminate on recursive ones.
export function withValueInventory(
  readme: string,
  schema: JsonSchema.JsonSchema,
  definitions: Readonly<Record<string, JsonSchema.JsonSchema>>,
) {
  const positions = new Map<string, Set<string>>();
  function record(reason: string, path: string) {
    const paths = positions.get(reason) ?? new Set();
    paths.add(path);
    positions.set(reason, paths);
  }
  function visit(node: unknown, path: string, fallback = false) {
    if (!Predicate.isObject(node)) return;
    if (Object.keys(node).length === 0) {
      record(fallback ? "Open union alternative" : "Unconstrained encoded JSON", path);
      return;
    }
    if (Predicate.isObject(node.not) && node.not.type === "null") {
      record("Empty struct: unrestricted array elements or object values", path);
    }
    if (Predicate.isObject(node.properties)) {
      for (const [key, field] of Object.entries(node.properties)) visit(field, `${path}.${key}`);
    } else if (node.type === "object" && (node.additionalProperties ?? true) === true) {
      record("Record without a constrained value schema", `${path}.*`);
    }
    if (node.type === "array" && node.items === undefined) {
      record("Array without a constrained item schema", `${path}[]`);
    }
    visit(node.items, `${path}[]`);
    visit(node.additionalProperties, `${path}.*`);
    for (const [i, branch] of (Array.isArray(node.anyOf) ? node.anyOf : []).entries()) {
      visit(branch, `${path}|${i}`, true);
    }
    for (const branch of Array.isArray(node.allOf) ? node.allOf : []) visit(branch, path);
  }
  if (!Predicate.isObject(schema.properties)) throw new Error("missing RPC schema roots");
  for (const [key, root] of Object.entries(schema.properties)) visit(root, key);
  for (const [key, definition] of Object.entries(definitions)) visit(definition, `#${key}`);
  const start = readme.indexOf(marker);
  if (start === -1) throw new Error("missing Value inventory section");
  const groups = Array.from(positions.keys())
    .sort()
    .map((reason) =>
      [
        `**${reason}:**`,
        ...Array.from(positions.get(reason) ?? [])
          .sort()
          .map((p) => `- \`${p}\``),
      ].join("\n"),
    );
  return `${readme.slice(0, start)}${marker}\n\n<details>\n<summary>All positions, grouped by reason</summary>\n\n${groups.join("\n\n")}\n\n</details>\n`;
}
