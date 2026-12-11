import { processTree, snapshotProcesses } from "./proc.mjs";

export const BUILT_SERVER_ENTRY = "apps/server/dist/bin.mjs";
const BUILT = /(?:^|\/)apps\/server\/dist\/bin\.mjs$/;
const SOURCE = /(?:^|\/)apps\/server\/src\/bin\.ts$/;

/** `ps` joins argv with spaces; a path containing a space splits, but the entry suffix survives. */
export const argvOf = (command) => command.split(/\s+/).filter(Boolean);

/**
 * Which server entry an app tree launched, from the argv of each process in it. Source
 * (`src/bin.ts`) or no recognisable server means the run is not comparable to Electron's build.
 * @param {string[][]} argvs
 * @returns {{ kind: "dist" | "src" | "unknown", entries: string[] }}
 */
export const classifyServerEntry = (argvs) => {
  const entries = [];
  let built = false;
  let source = false;
  for (const argv of argvs) {
    for (const arg of argv) {
      if (BUILT.test(arg)) built = true;
      else if (SOURCE.test(arg)) source = true;
      else continue;
      entries.push(arg);
    }
  }
  return { kind: source ? "src" : built ? "dist" : "unknown", entries };
};

/** Inspects only `rootPid` and its descendants, never the rest of the machine. */
export const observeServerEntry = (rootPid, table = snapshotProcesses()) =>
  classifyServerEntry(processTree(rootPid, table).map((pid) => argvOf(table.get(pid).command)));
