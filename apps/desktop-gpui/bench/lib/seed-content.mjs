// Varied message text for the seeded thread. A benchmark where every reply is the same string
// lets a client cache layout and highlighting across rows, which real threads never allow, so
// each turn gets one of 24 templates with its own numbers and identifiers.

const rng = (seed) => {
  let state = (seed * 2654435761) >>> 0 || 1;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
};

const NOUNS = ["cache", "router", "parser", "scheduler", "indexer", "session", "reducer", "queue"];
const VERBS = ["rewrote", "split", "inlined", "memoized", "batched", "debounced", "streamed"];
const FILES = [
  "src/store.ts",
  "src/lib/queue.ts",
  "crates/core/src/lib.rs",
  "app/main.py",
  "pkg/sync/sync.go",
];

const make = (n) => {
  const rand = rng(n);
  const int = (low, high) => low + Math.floor(rand() * (high - low + 1));
  const pick = (list) => list[Math.floor(rand() * list.length)];
  const noun = () => pick(NOUNS);
  const file = () => pick(FILES);
  return { int, pick, noun, file, verb: () => pick(VERBS) };
};

const TEMPLATES = [
  (n, r) => `## Summary

I ${r.verb()} the **${r.noun()}** in \`${r.file()}\` (change ${n}). Three things moved:

- the hot path no longer allocates per call
- errors carry the request id (\`req-${r.int(100, 999)}\`)
- the retry budget is ${r.int(2, 9)} instead of unbounded

Nothing outside that module changed.`,

  (n, r) => `Here is the helper:

\`\`\`ts
export function ${r.noun()}${n}<T>(items: readonly T[], size = ${r.int(8, 64)}): T[][] {
  const out: T[][] = [];
  for (let index = 0; index < items.length; index += size) {
    out.push(items.slice(index, index + size));
  }
  return out;
}
\`\`\`

It keeps order and never mutates the input.`,

  (n, r) => `### Findings for run ${n}

| check | result | ms |
| :-- | :-: | --: |
| typecheck | pass | ${r.int(900, 4000)} |
| lint | pass | ${r.int(200, 900)} |
| unit | ${r.int(0, 3) === 0 ? "1 flaky" : "pass"} | ${r.int(1000, 9000)} |
| browser | pass | ${r.int(3000, 15000)} |

The slowest step is the browser suite; the rest is noise.`,

  (n, r) => `The borrow checker complained because \`${r.noun()}\` is held across an await:

\`\`\`rust
async fn flush_${n}(state: &Mutex<State>) -> Result<usize, Error> {
    let batch = {
        let mut guard = state.lock().unwrap();
        std::mem::take(&mut guard.pending)
    };
    let sent = send_all(&batch).await?;
    Ok(sent.min(${r.int(10, 500)}))
}
\`\`\`

Dropping the guard before the \`.await\` fixes it.`,

  (n, r) => `1. Reproduce with \`vp test run ${file2(r)}\`
2. Bisect: the regression is in commit \`${hex(r, 7)}\`
3. Revert the ${r.noun()} change, keep the test
4. Re-land with the fix from step ${r.int(1, 3)}

> Note: step 3 is safe to skip if CI is already green.`,

  (n, r) => `\`\`\`python
def window_${n}(values, width=${r.int(3, 12)}):
    """Moving average over \`values\`."""
    total = sum(values[:width])
    out = [total / width]
    for i in range(width, len(values)):
        total += values[i] - values[i - width]
        out.append(total / width)
    return out
\`\`\`

Runs in O(n) and matches the numpy reference to ${r.int(6, 12)} places.`,

  (n, r) => `Run it with:

\`\`\`bash
export T3_RUN=${n}
vp run build --filter ${r.noun()} && \\
  node scripts/check.mjs --shard ${r.int(1, 4)}/4 --retries ${r.int(0, 3)}
\`\`\`

Exit code 0 means every shard passed.`,

  (n, r) => `The slow query was a missing index:

\`\`\`sql
create index if not exists idx_${r.noun()}_${n}
  on events (thread_id, ordinal desc)
  where status = 'completed';

select ordinal, count(*) from events
where thread_id = $1 and ordinal < ${r.int(1000, 90000)}
group by ordinal order by ordinal desc limit 50;
\`\`\`

Plan went from a seq scan to an index range scan.`,

  (n, r) => `## What I checked

- [x] config loads from \`${file2(r)}\`
- [x] defaults match the schema
- [ ] migration for existing installs (${r.int(1, 5)} left)
- [ ] docs

Open question: should \`${r.noun()}\` be opt-in?`,

  (n, r) => `Config for run ${n}:

\`\`\`json
{
  "name": "${r.noun()}-${n}",
  "retries": ${r.int(1, 6)},
  "timeoutMs": ${r.int(500, 30000)},
  "features": { "streaming": ${r.int(0, 1) === 1}, "compression": "zstd" }
}
\`\`\`

\`timeoutMs\` is per attempt, not total.`,

  (n, r) => `Diff for \`${r.file()}\`:

\`\`\`diff
@@ -${r.int(10, 80)},6 +${r.int(10, 80)},8 @@ export function ${r.noun()}() {
-  const value = compute(input);
+  const value = cache.get(input) ?? compute(input);
+  cache.set(input, value);
   return normalize(value);
 }
\`\`\`

Cache is bounded at ${r.int(64, 4096)} entries.`,

  (n, r) => `Three options for ${r.noun()} #${n}:

**A. Keep it.** No risk, but the ${r.int(5, 40)} ms stall stays.

**B. Move it to a worker.** Removes the stall; adds a message hop.

**C. Rewrite it.** Best long term, most review.

I'd take **B** now and revisit **C** next quarter.`,

  (n, r) => `\`\`\`go
func (s *Server) Drain${n}(ctx context.Context) error {
	ctx, cancel := context.WithTimeout(ctx, ${r.int(2, 30)}*time.Second)
	defer cancel()
	for _, c := range s.conns {
		if err := c.CloseGracefully(ctx); err != nil {
			return fmt.Errorf("drain %s: %w", c.ID(), err)
		}
	}
	return nil
}
\`\`\`

Connections close in registration order.`,

  (n, r) => `The ${r.noun()} is a *state machine*; here is the shape:

\`idle\` → \`loading\` → \`ready\` | \`failed\`

Transitions that were missing: \`failed → loading\` (retry) and \`ready → loading\` (refresh). Both now exist and are covered by ${r.int(2, 6)} tests.`,

  (n, r) => `\`\`\`yaml
name: bench-${n}
on:
  push:
    branches: [main]
jobs:
  test:
    runs-on: ubuntu-latest
    timeout-minutes: ${r.int(10, 45)}
    steps:
      - uses: actions/checkout@v4
      - run: vp i && vp run check:changed
\`\`\`

Added a timeout so a hung job cannot burn the whole quota.`,

  (n, r) => `Result of the profile (${r.int(3, 9)} runs, change ${n}):

| frame | before | after |
| :-- | --: | --: |
| p50 | ${r.int(2, 5)}.${r.int(0, 9)} ms | ${r.int(1, 3)}.${r.int(0, 9)} ms |
| p95 | ${r.int(8, 14)}.${r.int(0, 9)} ms | ${r.int(4, 7)}.${r.int(0, 9)} ms |
| p99 | ${r.int(14, 30)}.${r.int(0, 9)} ms | ${r.int(7, 12)}.${r.int(0, 9)} ms |

The tail improved most, which is what users notice.`,

  (n, r) => `\`\`\`tsx
export function ${cap(r.noun())}Row${n}({ item }: { item: Item }) {
  const [open, setOpen] = useState(false);
  return (
    <li className="row" data-open={open}>
      <button onClick={() => setOpen((value) => !value)}>{item.title}</button>
      {open ? <Details id={item.id} /> : null}
    </li>
  );
}
\`\`\`

Details mount lazily, so closed rows cost one element.`,

  (n, r) => `Short answer: yes, but only on ${r.pick(["macOS", "Linux", "Windows"])}.

Longer answer: the flag is read once at startup (\`${r.noun()}.enabled\`), so toggling it needs a restart. I added a banner that says so. Reference: issue #${r.int(1000, 9999)}.`,

  (n, r) => `\`\`\`css
.timeline-${n} {
  display: grid;
  grid-template-columns: ${r.int(24, 48)}px 1fr;
  gap: ${r.int(4, 16)}px;
  contain: layout paint;
  content-visibility: auto;
}
\`\`\`

\`contain\` keeps one row's reflow from touching its siblings.`,

  (n, r) => `Error was:

\`\`\`text
TypeError: Cannot read properties of undefined (reading '${r.noun()}')
    at resolve (${r.file()}:${r.int(10, 400)}:${r.int(3, 40)})
    at async Object.run (src/main.ts:${r.int(10, 120)}:9)
\`\`\`

Root cause: \`resolve\` ran before the ${r.noun()} was registered. Awaiting \`ready\` first removes the race.`,

  (n, r) => `Checklist for release ${r.int(1, 9)}.${r.int(0, 30)}.${n}:

1. Tag and build
   - sign the bundle
   - notarize (takes ~${r.int(3, 15)} min)
2. Smoke test on a clean profile
3. Publish notes
   - highlights
   - **breaking changes** (none this time)

Rollback is one command if step 2 fails.`,

  (n, r) => `\`\`\`toml
[package]
name = "${r.noun()}-${n}"
version = "0.${r.int(1, 30)}.${r.int(0, 9)}"
edition = "2024"

[dependencies]
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["rt", "net"] }
\`\`\`

No new dependencies; just a feature flag on \`tokio\`.`,

  (
    n,
    r,
  ) => `I looked at ${r.int(3, 12)} places that call \`${r.noun()}()\`. They fall into two groups:

- **Hot** (${r.int(1, 3)}): called per frame, must not allocate
- **Cold** (${r.int(2, 9)}): startup and settings, fine as is

Only the hot group changed. The inline math: \`cost = n × ${r.int(2, 9)} + ${r.int(10, 99)}\`.`,

  (n, r) => `## Plan for change ${n}

### 1. Prepare
Rename \`${r.noun()}\` → \`${r.noun()}Store\` everywhere.

### 2. Move
Relocate the module under \`${r.file().split("/")[0]}/\`.

### 3. Verify
\`\`\`bash
vp test run --changed
\`\`\`

Each step is its own commit so review stays small.`,
];

const hex = (r, length) => Array.from({ length }, () => "0123456789abcdef"[r.int(0, 15)]).join("");
const file2 = (r) => r.file();
const cap = (value) => value[0].toUpperCase() + value.slice(1);

export const TEMPLATE_COUNT = TEMPLATES.length;

/** Markdown for the assistant reply of turn `ordinal`; deterministic, different per turn. */
export const assistantText = (ordinal) =>
  TEMPLATES[ordinal % TEMPLATES.length](ordinal, make(ordinal));

const PROMPTS = [
  "Why is the timeline slow when I scroll fast?",
  "Add a retry to the sync step.",
  "Can you split this module in two?",
  "What does this error mean?",
  "Write a test for the empty case.",
  "Rename the store and update callers.",
  "Summarize what changed since yesterday.",
  "Is this safe to ship?",
  "Make the config reload without a restart.",
  "Profile the startup path.",
  "Explain the diff in plain words.",
  "Add logging around the queue.",
];

export const userText = (ordinal) => `${PROMPTS[ordinal % PROMPTS.length]} (turn ${ordinal})`;

const THOUGHTS = [
  "Reading the modules, then editing them and running the checks.",
  "The failing case is the empty input; checking how callers handle it.",
  "Two helpers share state, so they need to change together.",
  "Looking for the cheapest fix that keeps the public signature.",
  "The test output points at the second module, not the first.",
  "I should confirm the diff does not touch generated files.",
];

export const reasoningText = (ordinal) =>
  `${THOUGHTS[ordinal % THOUGHTS.length]} (step ${ordinal})`;

/** Appended to command output so cloned tool runs differ in size and content. */
export const commandSummary = (ordinal) => {
  const r = make(ordinal);
  return `\n Test Files  ${r.int(1, 6)} passed (${r.int(1, 6)})\n      Tests  ${r.int(20, 400)} passed\n   Duration  ${r.int(120, 4800)}ms\n`;
};
