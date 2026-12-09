// Writes Tern's THIRD_PARTY_NOTICES.txt: the Rust crates linked into `tern`, the Node.js runtime
// embedded in the server executable, and the server/web packages the repo's own license pipeline
// recorded in client/third-party-licenses.json.
// Usage: node third-party-notices.mjs --out <file> --runtime <t3-runtime dir> --node-license <file>
import * as NodeChildProcess from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeUtil from "node:util";

const { values: args } = NodeUtil.parseArgs({
  options: {
    out: { type: "string" },
    runtime: { type: "string" },
    "node-license": { type: "string" },
    target: { type: "string", default: "aarch64-apple-darwin" },
  },
});
for (const name of ["out", "runtime", "node-license"]) {
  if (!args[name]) throw new Error(`missing --${name}`);
}

const workspaceDir = NodePath.resolve(import.meta.dirname, "..");
const repoRoot = NodePath.resolve(workspaceDir, "../..");
const spdxDir = NodePath.join(repoRoot, "third-party-licenses/spdx/v3.28.0");
const rule = "=".repeat(78);

function shippedCrates() {
  const metadata = JSON.parse(
    NodeChildProcess.execFileSync(
      "cargo",
      ["metadata", "--format-version", "1", "--locked", "--filter-platform", args.target],
      { cwd: workspaceDir, maxBuffer: 256 * 1024 * 1024, encoding: "utf8" },
    ),
  );
  const packages = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const workspace = new Set(metadata.workspace_members);
  const root = metadata.packages.find((pkg) => pkg.name === "t3_app" && workspace.has(pkg.id));
  // Only normal dependencies end up in the binary; build scripts and dev-deps do not ship.
  const seen = new Set([root.id]);
  const queue = [root.id];
  while (queue.length > 0) {
    for (const dep of nodes.get(queue.shift()).deps) {
      if (seen.has(dep.pkg) || !dep.dep_kinds.some((kind) => kind.kind === null)) continue;
      seen.add(dep.pkg);
      queue.push(dep.pkg);
    }
  }
  return [...seen]
    .filter((id) => !workspace.has(id))
    .map((id) => packages.get(id))
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
}

function licenseTexts(pkg) {
  const dir = NodePath.dirname(pkg.manifest_path);
  const files = NodeFS.readdirSync(dir)
    .filter((name) => /^(licen[cs]e|copying|notice|copyright|unlicense)/i.test(name))
    .map((name) => NodePath.join(dir, name));
  if (pkg.license_file) files.push(NodePath.resolve(dir, pkg.license_file));
  const unique = [...new Set(files)].filter((file) => NodeFS.statSync(file).isFile());
  if (unique.length > 0) {
    return unique.map((file) => NodeFS.readFileSync(file, "utf8").trim());
  }
  // The crate ships no license file; fall back to the standard text of each named license.
  const ids = (pkg.license ?? "").split(/\s+|[()/]/).filter((id) => /^[A-Za-z0-9.-]+$/.test(id));
  return ids
    .filter((id) => !["OR", "AND", "WITH"].includes(id))
    .map((id) => NodePath.join(spdxDir, `${id}.json`))
    .filter((file) => NodeFS.existsSync(file))
    .map((file) => JSON.parse(NodeFS.readFileSync(file, "utf8")).licenseText.trim());
}

function crateSection() {
  // Many crates carry byte-identical license texts, so each distinct text is printed once.
  const groups = new Map();
  for (const pkg of shippedCrates()) {
    const texts = licenseTexts(pkg);
    const key = NodeCrypto.createHash("sha256").update(texts.join("\0")).digest("hex");
    const group = groups.get(key) ?? { texts, crates: [] };
    group.crates.push(`${pkg.name} ${pkg.version} (${pkg.license ?? "license not declared"})`);
    groups.set(key, group);
  }
  const count = [...groups.values()].reduce((sum, group) => sum + group.crates.length, 0);
  const body = [...groups.values()].map((group) =>
    [
      rule,
      ...group.crates,
      "-".repeat(78),
      group.texts.length > 0 ? group.texts.join("\n\n") : "(no license text found)",
    ].join("\n"),
  );
  return [`Rust crates compiled into Contents/MacOS/tern (${count} crates)`, ...body].join("\n\n");
}

function runtimeSection() {
  const file = NodePath.join(args.runtime, "client/third-party-licenses.json");
  const { entries } = JSON.parse(NodeFS.readFileSync(file, "utf8"));
  const body = entries.map((entry) =>
    [
      rule,
      `${entry.name}${entry.version ? ` ${entry.version}` : ""} (${entry.license ?? "unknown"})`,
      entry.sourceUrl ?? "",
      "-".repeat(78),
      (entry.noticeText ?? "").trim(),
    ]
      .filter((line) => line !== "")
      .join("\n"),
  );
  return [
    `Server runtime packages in Contents/Resources/t3-runtime (${entries.length} entries, from client/third-party-licenses.json)`,
    ...body,
  ].join("\n\n");
}

const sections = [
  [
    "Tern third-party notices",
    "",
    "Tern is an unofficial fork based on the T3 Code source code. Its own code is",
    "MIT licensed:",
    "",
    NodeFS.readFileSync(NodePath.join(repoRoot, "LICENSE"), "utf8").trim(),
  ].join("\n"),
  [
    "Node.js runtime embedded in Contents/Resources/t3-runtime/t3",
    rule,
    NodeFS.readFileSync(args["node-license"], "utf8").trim(),
  ].join("\n\n"),
  crateSection(),
  runtimeSection(),
];
NodeFS.writeFileSync(args.out, `${sections.join(`\n\n${rule}\n${rule}\n\n`)}\n`);
console.log(`wrote ${args.out} (${NodeFS.statSync(args.out).size} bytes)`);
