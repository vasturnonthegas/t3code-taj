// Pure checks for which server entry an app process tree launched.
//   node --test apps/desktop-gpui/bench/test/server-entry.test.mjs
import * as NodeAssert from "node:assert/strict";
import * as NodeTest from "node:test";

import { argvOf, classifyServerEntry, observeServerEntry } from "../lib/server-entry.mjs";

const { describe, it } = NodeTest;
const app = ["/repo/apps/desktop-gpui/target/release/t3-gpui"];
const dist = ["/usr/local/bin/node", "/repo/apps/server/dist/bin.mjs", "--mode", "desktop"];
const src = ["node", "--experimental-strip-types", "/repo/apps/server/src/bin.ts"];

describe("classifyServerEntry", () => {
  it("accepts the built bundle", () => {
    NodeAssert.deepEqual(classifyServerEntry([app, dist]), {
      kind: "dist",
      entries: ["/repo/apps/server/dist/bin.mjs"],
    });
  });

  it("flags the source entry, even next to a built one", () => {
    NodeAssert.equal(classifyServerEntry([app, src]).kind, "src");
    NodeAssert.equal(classifyServerEntry([app, dist, src]).kind, "src");
  });

  it("is unknown when no server process is in the tree", () => {
    NodeAssert.deepEqual(classifyServerEntry([app]), { kind: "unknown", entries: [] });
    NodeAssert.equal(classifyServerEntry([]).kind, "unknown");
  });

  it("matches relative entries but not lookalike paths", () => {
    NodeAssert.equal(classifyServerEntry([["node", "apps/server/dist/bin.mjs"]]).kind, "dist");
    for (const arg of [
      "/repo/apps/server/dist/bin.mjs.map",
      "/repo/other-apps/server/dist/bin.mjs",
      "/repo/apps/server/dist/bin.mjs/x",
    ])
      NodeAssert.equal(classifyServerEntry([["node", arg]]).kind, "unknown", arg);
  });
});

describe("observeServerEntry", () => {
  it("reads only the tree under the root pid", () => {
    const table = new Map([
      [10, { ppid: 1, rssKb: 1, command: app[0] }],
      [11, { ppid: 10, rssKb: 1, command: dist.join(" ") }],
      [99, { ppid: 1, rssKb: 1, command: src.join(" ") }],
    ]);
    NodeAssert.equal(observeServerEntry(10, table).kind, "dist");
    NodeAssert.equal(observeServerEntry(99, table).kind, "src");
  });

  it("splits a ps command line on whitespace", () => {
    NodeAssert.deepEqual(argvOf("  node   a.mjs  b "), ["node", "a.mjs", "b"]);
  });
});
