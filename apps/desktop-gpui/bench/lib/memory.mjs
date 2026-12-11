import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { processTree, snapshotProcesses } from "./proc.mjs";

const MB = 1024 * 1024;

/** Which part of the app a process is, from its command line. */
export const roleOf = (pid, rootPid, command) => {
  if (pid === rootPid) return "main";
  const type = /--type=([a-z-]+)/.exec(command)?.[1];
  if (type === "renderer") return "renderer";
  if (type === "gpu-process") return "gpu";
  if (type) return `utility:${type}`;
  // The bundled server is the Electron binary re-run as plain Node, so it has no --type.
  return "server-or-child";
};

/**
 * Total memory of every process under `rootPid`: `ps` RSS (the gate's metric; shared framework
 * pages count once per process, so it over-reports) and macOS `footprint` (what Activity
 * Monitor calls Memory; shared pages are attributed once), both summed over the whole tree.
 */
export const sampleMemory = (rootPid) => {
  const table = snapshotProcesses();
  const pids = processTree(rootPid, table);
  // An empty tree means the app already exited; a 0 MB sample would silently pass the gate.
  if (pids.length === 0) throw new Error(`sampleMemory: no live process under pid ${rootPid}`);
  const byRole = {};
  let rssKb = 0;
  for (const pid of pids) {
    const info = table.get(pid);
    rssKb += info.rssKb;
    const role = roleOf(pid, rootPid, info.command);
    byRole[role] ??= { processes: 0, rssMb: 0 };
    byRole[role].processes += 1;
    byRole[role].rssMb += info.rssKb / 1024;
  }
  for (const entry of Object.values(byRole)) entry.rssMb = Math.round(entry.rssMb * 10) / 10;
  return { processes: pids.length, rssMb: rssKb / 1024, byRole, footprintMb: footprintMb(pids) };
};

const footprintMb = (pids) => {
  // oxlint-disable-next-line t3code/no-global-process-runtime -- Standalone script has no Effect runtime.
  if (process.platform !== "darwin") return null;
  const file = NodePath.join(NodeOS.tmpdir(), `t3bench-footprint-${process.pid}.json`);
  try {
    NodeChildProcess.execFileSync(
      "footprint",
      ["--json", file, ...pids.flatMap((pid) => ["-p", `${pid}`])],
      {
        stdio: "ignore",
      },
    );
    const report = JSON.parse(NodeFS.readFileSync(file, "utf8"));
    const total = report.processes.reduce((sum, entry) => sum + entry.footprint, 0);
    return Math.round((total / MB) * 10) / 10;
  } catch {
    return null;
  } finally {
    NodeFS.rmSync(file, { force: true });
  }
};
