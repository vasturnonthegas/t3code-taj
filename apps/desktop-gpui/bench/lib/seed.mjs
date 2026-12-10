// Builds the isolated T3 home every benchmark run starts from: one project with one thread of
// N synthetic messages. The first two turns come from the real server (Replay (dev) provider
// through the CLI); the rest are clones of the second turn written straight into the isolated
// statev2.sqlite, because 2,500 real replayed turns would take hours.
import * as NodeCrypto from "node:crypto";
import * as NodeSqlite from "node:sqlite";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeNet from "node:net";

import { killTree, run, sleep, spawnLogged } from "./proc.mjs";
import { assistantText, commandSummary, reasoningText, userText } from "./seed-content.mjs";

export const freePort = () =>
  new Promise((resolve, reject) => {
    const server = NodeNet.createServer();
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
    server.on("error", reject);
  });

const TEMPLATE_ORDINAL = 2;
// Turn items a plain conversation has; `heavy` adds the tool/reasoning/todo/file items too.
const CHAT_ITEM_TYPES = new Set(["user_message", "assistant_message"]);
const CHAT_NODE_KINDS = new Set(["root_turn", "assistant_message"]);
const SKIPPED_ITEM_TYPES = new Set(["checkpoint"]);
const SECONDS_PER_TURN = 90;

const columnsOf = (db, table) =>
  db
    .prepare(`pragma table_info(${table})`)
    .all()
    .map((column) => column.name);

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

/** A uuid that is stable for (original, ordinal) and unique per turn. */
const deriveUuid = (original, ordinal) => {
  const hex = NodeCrypto.createHash("sha1").update(`${original}:${ordinal}`).digest("hex");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
};

const substitute = (value, ordinal, turnUuids) =>
  value
    .replace(/(ordinal(?:%25)*(?:%3A|:))2(?!\d)/g, `$1${ordinal}`)
    .replace(/(turn(?:%25)*(?:%3A|:))2(?!\d)/g, `$1${ordinal}`)
    .replace(/"ordinal":2(?=\d{6}\b)/g, `"ordinal":${ordinal}`)
    .replace(/"ordinal":2(?!\d)/g, `"ordinal":${ordinal}`)
    .replace(UUID, (uuid) => (turnUuids.has(uuid) ? deriveUuid(uuid, ordinal) : uuid))
    .replace(/\bTurn 2\b/g, `Turn ${ordinal}`)
    .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z/g, (iso) =>
      new Date(
        Date.parse(iso) + (ordinal - TEMPLATE_ORDINAL) * SECONDS_PER_TURN * 1000,
      ).toISOString(),
    );

// Cloned rows carry the template turn's text. Replace it so no two turns render identically.
// Returns the (possibly rewritten) payload_json for a row of `table`.
const varyPayload = (table, row, payloadJson, ordinal) => {
  if (typeof payloadJson !== "string") return payloadJson;
  const kind =
    table === "projection_messages"
      ? row.role
      : table === "projection_turn_items"
        ? row.type
        : null;
  if (!kind) return payloadJson;
  const text = {
    user: userText,
    user_message: userText,
    assistant: assistantText,
    assistant_message: assistantText,
    reasoning: reasoningText,
  }[kind];
  if (!text && kind !== "command_execution") return payloadJson;
  const payload = JSON.parse(payloadJson);
  if (kind === "command_execution") {
    if (typeof payload.output === "string") payload.output += commandSummary(ordinal);
  } else {
    payload.text = text(ordinal);
  }
  return JSON.stringify(payload);
};

/**
 * Appends `turns` clones of run 2 to the thread, each adding a user and an assistant message.
 * The server must be stopped: the rows are written behind its back.
 */
export const cloneTurns = (dbPath, { turns, profile }) => {
  const db = new NodeSqlite.DatabaseSync(dbPath);
  try {
    const run2 = db
      .prepare("select * from orchestration_v2_projection_runs where ordinal = ?")
      .get(TEMPLATE_ORDINAL);
    if (!run2) throw new Error("template run (ordinal 2) missing from the seeded database");
    const runId = run2.run_id;
    const select = (table, where, ...params) =>
      db.prepare(`select * from orchestration_v2_${table} where ${where}`).all(...params);

    const attempts = select("projection_run_attempts", "run_id = ?", runId);
    const nodes = select("projection_nodes", "run_id = ?", runId).filter(
      (row) => profile === "heavy" || CHAT_NODE_KINDS.has(row.kind),
    );
    const messages = select("projection_messages", "run_id = ?", runId);
    const items = select("projection_turn_items", "run_id = ?", runId).filter(
      (row) =>
        !SKIPPED_ITEM_TYPES.has(row.type) && (profile === "heavy" || CHAT_ITEM_TYPES.has(row.type)),
    );
    const itemIds = new Set(items.map((row) => row.turn_item_id));
    const positions = select("turn_item_positions", "thread_id = ?", run2.thread_id).filter((row) =>
      itemIds.has(row.turn_item_id),
    );
    const providerTurns = select(
      "projection_provider_turns",
      `run_attempt_id in (${attempts.map(() => "?").join(",")})`,
      ...attempts.map((row) => row.attempt_id),
    );
    const plans = profile === "heavy" ? select("projection_plans", "run_id = ?", runId) : [];

    // ids that belong to the template turn alone (tool call uuids, plan uuids, client ids); the
    // thread and provider-instance uuids also appear in run 1 and must stay as they are.
    const uuidsIn = (rows) => {
      const found = new Set();
      for (const row of rows) {
        for (const value of Object.values(row)) {
          if (typeof value === "string")
            for (const uuid of value.match(UUID) ?? []) found.add(uuid);
        }
      }
      return found;
    };
    const run1 = db
      .prepare("select run_id from orchestration_v2_projection_runs where ordinal = 1")
      .get();
    const sharedUuids = uuidsIn([
      ...select("projection_nodes", "run_id = ?", run1.run_id),
      ...select("projection_turn_items", "run_id = ?", run1.run_id),
      ...select("projection_messages", "run_id = ?", run1.run_id),
      ...select("projection_run_attempts", "run_id = ?", run1.run_id),
      run1,
    ]);
    const turnUuids = new Set(
      [
        ...uuidsIn([
          run2,
          ...attempts,
          ...providerTurns,
          ...nodes,
          ...messages,
          ...items,
          ...plans,
          ...positions,
        ]),
      ].filter((uuid) => !sharedUuids.has(uuid)),
    );

    const plan = [
      ["projection_runs", [run2]],
      ["projection_run_attempts", attempts],
      ["projection_provider_turns", providerTurns],
      ["projection_nodes", nodes],
      ["projection_messages", messages],
      ["projection_turn_items", items],
      ["projection_plans", plans],
      ["turn_item_positions", positions],
    ].map(([table, rows]) => {
      const columns = columnsOf(db, `orchestration_v2_${table}`);
      return {
        table,
        rows,
        columns,
        insert: db.prepare(
          `insert into orchestration_v2_${table} (${columns.join(",")}) values (${columns
            .map(() => "?")
            .join(",")})`,
        ),
      };
    });

    const firstOrdinal =
      db.prepare("select max(ordinal) m from orchestration_v2_projection_runs").get().m + 1;
    db.exec("begin");
    for (let ordinal = firstOrdinal; ordinal < firstOrdinal + turns; ordinal++) {
      for (const { table, rows, columns, insert } of plan) {
        for (const row of rows) {
          insert.run(
            ...columns.map((column) => {
              const value = row[column];
              if (typeof value === "string") {
                const substituted = substitute(value, ordinal, turnUuids);
                return column === "payload_json"
                  ? varyPayload(table, row, substituted, ordinal)
                  : substituted;
              }
              if (typeof value !== "number") return value;
              if (table === "projection_runs" && column === "ordinal") return ordinal;
              if (table === "projection_provider_turns" && column === "ordinal") return ordinal;
              if (column === "ordinal") return ordinal * 1_000_000 + (value % 1_000_000);
              return value;
            }),
          );
        }
      }
    }
    db.prepare("update orchestration_v2_projection_provider_threads set last_run_ordinal = ?").run(
      firstOrdinal + turns - 1,
    );
    db.exec("commit");
  } finally {
    db.close();
  }
};

const databasePath = (dir) => NodePath.join(dir, "t3", "userdata", "statev2.sqlite");
const manifestPath = (dir) => NodePath.join(dir, "bench-seed.json");

const identifySeed = async (dir, profile) => {
  const path = databasePath(dir);
  for (const suffix of ["-wal", "-journal"]) {
    if (NodeFS.statSync(path + suffix, { throwIfNoEntry: false })?.size)
      throw new Error("golden database must be closed and checkpointed before hashing");
  }
  const db = new NodeSqlite.DatabaseSync(path, { readOnly: true });
  let stats;
  try {
    const threads = db
      .prepare("select distinct thread_id from orchestration_v2_projection_runs")
      .all();
    if (threads.length !== 1) throw new Error("expected one seeded thread");
    const threadId = threads[0].thread_id;
    const count = (table) =>
      db
        .prepare(`select count(*) c from orchestration_v2_${table} where thread_id = ?`)
        .get(threadId).c;
    stats = {
      threadId,
      profile,
      runs: count("projection_runs"),
      messages: count("projection_messages"),
      turnItems: count("projection_turn_items"),
      nodes: count("projection_nodes"),
      distinctAssistantTexts: db
        .prepare(
          "select count(distinct json_extract(payload_json, '$.text')) c from orchestration_v2_projection_messages where thread_id = ? and role = 'assistant'",
        )
        .get(threadId).c,
    };
  } finally {
    db.close();
  }
  const hash = NodeCrypto.createHash("sha256");
  for await (const chunk of NodeFS.createReadStream(path)) hash.update(chunk);
  return { ...stats, dbSha256: hash.digest("hex") };
};

/** Check the actual copy about to launch, not just the original golden's manifest. */
export const verifySeed = async (dir, config) => {
  const stored = JSON.parse(NodeFS.readFileSync(manifestPath(dir), "utf8"));
  const actual = await identifySeed(dir, config.profile);
  if (Object.entries(actual).some(([key, value]) => stored?.[key] !== value))
    throw new Error("golden seed metadata does not match the copied database or requested profile");
  if (actual.messages !== config.messages)
    throw new Error(`golden contains ${actual.messages} messages; expected ${config.messages}`);
  return actual;
};

/**
 * Creates `<root>/golden`: a T3 base dir (`t3/`) and fake HOME (`home/`) holding one project and
 * one thread of about `messages` messages. Runs copy this directory instead of re-seeding.
 */
export const seedGolden = async ({
  repoRoot,
  golden,
  messages,
  profile,
  node = process.execPath,
  onSpawn = () => {},
  onStop = () => {},
}) => {
  const baseDir = NodePath.join(golden, "t3");
  const home = NodePath.join(golden, "home");
  const project = NodePath.join(golden, "project");
  NodeFS.mkdirSync(golden, { mode: 0o700 });
  NodeFS.mkdirSync(NodePath.join(baseDir, "userdata"), { recursive: true });
  NodeFS.mkdirSync(home, { recursive: true });
  NodeFS.mkdirSync(project, { recursive: true });
  NodeFS.writeFileSync(NodePath.join(project, "README.md"), "# bench\n");
  // Isolated git: no global/system config, no signing, no hooks, nothing from the host user.
  const gitEnv = {
    PATH: process.env.PATH,
    HOME: home,
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_SYSTEM: "/dev/null",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_TERMINAL_PROMPT: "0",
  };
  const git = (...args) =>
    run("git", ["-c", "commit.gpgsign=false", ...args], { cwd: project, env: gitEnv });
  git("init", "-q", "-b", "main");
  git("add", ".");
  git(
    "-c",
    "user.email=bench@t3.codes",
    "-c",
    "user.name=bench",
    "-c",
    "core.hooksPath=/dev/null",
    "commit",
    "-qm",
    "init",
  );

  // The bundled desktop server has no Replay (dev) provider; the source server needs it
  // registered by hand.
  NodeFS.writeFileSync(
    NodePath.join(baseDir, "userdata", "settings.json"),
    JSON.stringify({
      providerInstances: {
        devReplay: {
          displayName: "Replay (dev)",
          driver: "acpRegistry",
          config: {
            source: "local",
            commandPath: node,
            commandArgs: [NodePath.join(repoRoot, "apps/server/scripts/dev-replay-agent.ts")],
          },
        },
      },
    }),
  );

  const serverDir = NodePath.join(repoRoot, "apps/server");
  const env = {
    ...process.env,
    HOME: home,
    T3CODE_DEV_SEED: "0",
    T3CODE_AUTO_BOOTSTRAP_PROJECT_FROM_CWD: "0",
    OTEL_SDK_DISABLED: "true",
  };
  for (const name of ["T3CODE_HOME", "VITE_HTTP_URL", "VITE_WS_URL"]) delete env[name];
  const port = await freePort();
  const server = spawnLogged(
    node,
    ["src/bin.ts", "serve", "--base-dir", baseDir, "--port", `${port}`, "--host", "127.0.0.1"],
    { cwd: serverDir, env },
  );
  onSpawn(server.child.pid);
  try {
    const deadline = Date.now() + 120_000;
    for (;;) {
      if (Date.now() > deadline) throw new Error(`seed server never came up:\n${server.tail()}`);
      if (server.child.exitCode !== null) throw new Error(`seed server exited:\n${server.tail()}`);
      try {
        if ((await fetch(`http://127.0.0.1:${port}/`)).ok) break;
      } catch {
        // not listening yet
      }
      await sleep(250);
    }
    const cli = (...args) =>
      run(node, ["src/bin.ts", ...args, "--base-dir", baseDir], { cwd: serverDir, env });
    cli("project", "add", project);
    // Two real turns on bench-heavy: the first creates the thread, the second is the clone template.
    // The provider's model catalog arrives from a background probe; retry until it lists the model.
    let started;
    for (const deadline = Date.now() + 120_000; ; await sleep(2_000)) {
      try {
        started = JSON.parse(
          cli(
            "thread",
            "start",
            project,
            "Start",
            "--title",
            "Bench 5k",
            "--provider",
            "devReplay",
            "--model",
            "bench-heavy",
            "--wait",
            "--json",
          )
            .trim()
            .split("\n")
            .at(-1),
        );
        break;
      } catch (error) {
        if (!String(error.stderr).includes("not advertised") || Date.now() > deadline) throw error;
      }
    }
    cli("thread", "send", started.threadId, "Turn 2", "--wait", "--json");
  } finally {
    await killTree(server.child.pid);
    onStop(server.child.pid);
  }
  cloneTurns(databasePath(golden), { turns: Math.max(0, Math.ceil(messages / 2) - 2), profile });
  const seed = await identifySeed(golden, profile);
  NodeFS.writeFileSync(manifestPath(golden), `${JSON.stringify(seed, null, 2)}\n`, { flag: "wx" });
  return seed;
};
