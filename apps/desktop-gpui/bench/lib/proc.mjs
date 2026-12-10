import * as NodeChildProcess from "node:child_process";

/** One `ps` snapshot: pid -> { ppid, rssKb, command }. */
export const snapshotProcesses = () => {
  const out = NodeChildProcess.execFileSync("ps", ["-axo", "pid=,ppid=,rss=,command="], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const table = new Map();
  for (const line of out.split("\n")) {
    const match = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line);
    if (match) {
      table.set(Number(match[1]), {
        ppid: Number(match[2]),
        rssKb: Number(match[3]),
        command: match[4],
      });
    }
  }
  return table;
};

/** `root` and every descendant of it in the process table. */
export const processTree = (root, table = snapshotProcesses()) => {
  const children = new Map();
  for (const [pid, info] of table) {
    if (!children.has(info.ppid)) children.set(info.ppid, []);
    children.get(info.ppid).push(pid);
  }
  const tree = [];
  const queue = [root];
  while (queue.length > 0) {
    const pid = queue.shift();
    if (!table.has(pid)) continue;
    tree.push(pid);
    queue.push(...(children.get(pid) ?? []));
  }
  return tree;
};

/**
 * Stops a process we spawned and everything below it. PIDs come from our own spawn and its
 * parent links, never from matching a name.
 */
export const killTree = async (root) => {
  const tree = processTree(root);
  const signal = (name) => {
    for (const pid of [...tree].reverse()) {
      try {
        process.kill(pid, name);
      } catch {
        // already gone
      }
    }
  };
  signal("SIGTERM");
  const deadline = Date.now() + 8_000;
  while (Date.now() < deadline && tree.some(isAlive)) {
    await sleep(100);
  }
  if (tree.some(isAlive)) signal("SIGKILL");
};

const isAlive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export const spawnLogged = (command, args, options) => {
  const child = NodeChildProcess.spawn(command, args, {
    stdio: ["ignore", "pipe", "pipe"],
    ...options,
  });
  const log = [];
  const keep = (chunk) => {
    log.push(chunk.toString());
    if (log.length > 200) log.shift();
  };
  child.stdout.on("data", keep);
  child.stderr.on("data", keep);
  return { child, tail: () => log.join("").slice(-4_000) };
};

export const run = (command, args, options) =>
  NodeChildProcess.execFileSync(command, args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    stdio: ["ignore", "pipe", "pipe"],
    ...options,
  });
