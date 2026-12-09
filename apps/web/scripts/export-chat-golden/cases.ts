// Fixture streams for the chat model goldens. Recorded streams come from the protocol crate's
// fixtures (Replay `devReplay` provider); synthetic items are clones of recorded ones, so every
// item still decodes with the wire schemas.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

type Wire = Record<string, any>;

export interface CaseContext {
  readonly isWorking?: boolean;
  readonly runlessWorkActive?: boolean;
  readonly latestRun?: {
    readonly runId: string;
    readonly status: string;
    readonly startedAt: string | null;
    readonly completedAt: string | null;
    readonly turnEnded: boolean;
  } | null;
  readonly runningRunId?: string | null;
  readonly activeTurnStartedAt?: string | null;
  readonly pendingApprovalRequestIds?: ReadonlyArray<string>;
  readonly expandedRunIds?: ReadonlyArray<string>;
  readonly expandedAttemptIds?: ReadonlyArray<string>;
  readonly expandedWorkGroupIds?: ReadonlyArray<string>;
  readonly toolCallVisibility?: "showAll" | "hideSuccessful" | "hideAll" | "zen";
  readonly supportsConversationRollback?: boolean;
  readonly threadStartCheckpointAvailable?: boolean;
  readonly checkpoints?: ReadonlyArray<{
    readonly runId: string;
    readonly checkpointTurnCount: number;
    readonly status: string;
  }>;
  readonly historyGapOrdinals?: ReadonlyArray<number>;
  readonly revealedMessageId?: string | null;
}

export interface ChatCase {
  readonly name: string;
  readonly description: string;
  readonly stream: ReadonlyArray<Wire>;
  /** Derive rows after the first `after` stream items, with `context` over the defaults. */
  readonly checkpoints: ReadonlyArray<{
    readonly after: number;
    readonly label: string;
    readonly context?: CaseContext;
  }>;
}

const clone = <T>(value: T): T => structuredClone(value);

/** Renumbers events after the snapshot so inserted items keep the stream gap-free. */
function sequenced(items: ReadonlyArray<Wire>): Wire[] {
  let sequence = 0;
  return items.map((item) => {
    if (item.kind === "snapshot") {
      sequence = item.snapshotSequence;
      return item;
    }
    if (item.kind === "synchronized") return item;
    sequence += 1;
    return { ...item, sequence };
  });
}

const turnItems = (stream: ReadonlyArray<Wire>) =>
  stream.filter((item) => item.kind === "event" && item.event.type === "turn-item.updated");

const indexOfSequence = (stream: ReadonlyArray<Wire>, sequence: number) =>
  stream.findIndex((item) => item.sequence === sequence);

function lastItem(stream: ReadonlyArray<Wire>, type: string): Wire {
  const found = turnItems(stream).findLast((item) => item.event.payload.type === type);
  if (!found) throw new Error(`No ${type} in stream`);
  return found;
}

function turnItemEvent(template: Wire, payload: Wire): Wire {
  const event = clone(template);
  event.event.id = `${template.event.id}:${payload.id}:${payload.status}`;
  event.event.occurredAt = payload.updatedAt;
  event.event.payload = payload;
  return event;
}

function eventOf(template: Wire, type: string, payload: unknown): Wire {
  const event = clone(template);
  event.event.id = `${template.event.id}:${type}`;
  event.event.type = type;
  event.event.payload = payload;
  return event;
}

const at = (base: string, ms: number) => new Date(Date.parse(base) + ms).toISOString();

function derivedItem(template: Wire, id: string, ordinal: number, fields: Wire): Wire {
  const item = clone(template.event.payload);
  for (const key of ["output", "outputOmitted", "exitCode", "changes", "toolName", "input"]) {
    delete item[key];
  }
  return {
    ...item,
    id,
    nodeId: item.nodeId,
    nativeItemRef: null,
    ordinal,
    ...fields,
  };
}

export function CASES(crateDir: string): ChatCase[] {
  const recorded = (name: string): Wire[] =>
    JSON.parse(
      NodeFS.readFileSync(
        NodePath.join(
          crateDir,
          "..",
          "t3_protocol",
          "tests",
          "fixtures",
          `stream_thread_${name}.json`,
        ),
        "utf8",
      ),
    );
  const showcase = recorded("showcase");
  const approval = recorded("approval");
  const command = recorded("command_output");
  const interrupt = recorded("interrupt");

  const assistantRunning = showcase[indexOfSequence(showcase, 32)]!;
  const assistantText: string = assistantRunning.event.payload.text;
  const assistantId: string = assistantRunning.event.payload.id;
  const occurred: string = assistantRunning.event.occurredAt;
  const delta = (offset: number, chunk: string, extra: Wire = {}): Wire => ({
    kind: "text-delta",
    sequence: 0,
    target: "turn-item",
    id: assistantId,
    offset,
    chunk,
    occurredAt: occurred,
    ...extra,
  });
  const utf16 = (text: string) => text.length;
  const rocket = "Adding it now 🚀 ";
  const coder = "👩‍💻 done 🇯🇵.";
  const streaming = sequenced([
    ...showcase.slice(0, indexOfSequence(showcase, 32) + 1),
    delta(utf16(assistantText), rocket),
    delta(utf16(assistantText) + utf16(rocket), coder),
    // Stale offset: the client must resync instead of splicing.
    delta(utf16(assistantText), "lost"),
    {
      kind: "text-delta",
      sequence: 0,
      target: "message",
      id: "message:missing",
      offset: 0,
      chunk: "orphan",
      occurredAt: occurred,
    },
    ...showcase.slice(indexOfSequence(showcase, 32) + 1, indexOfSequence(showcase, 36)),
  ]);
  const streamingCheck = indexOfSequence(showcase, 32) + 3;

  const plainChat = sequenced(
    command.filter(
      (item) =>
        item.kind !== "event" ||
        item.event.type !== "turn-item.updated" ||
        ["user_message", "assistant_message"].includes(item.event.payload.type),
    ),
  );

  const userTemplate = lastItem(showcase, "user_message");
  const unknown = sequenced([
    ...plainChat,
    turnItemEvent(userTemplate, {
      ...clone(userTemplate.event.payload),
      id: "turn-item:future",
      type: "hologram",
      ordinal: 2_000_000,
    }),
    eventOf(userTemplate, "thread.teleported", { threadId: userTemplate.event.threadId }),
  ]);

  // File edits: the showcase's pending edit lands, followed by a multi-file edit.
  const fileTemplate = lastItem(showcase, "file_change");
  const fileBase: Wire = fileTemplate.event.payload;
  const fileDone = turnItemEvent(fileTemplate, {
    ...clone(fileBase),
    status: "completed",
    completedAt: at(fileBase.updatedAt, 400),
    updatedAt: at(fileBase.updatedAt, 400),
  });
  const multiFile = turnItemEvent(fileTemplate, {
    ...clone(fileBase),
    id: `${fileBase.id}:multi`,
    ordinal: fileBase.ordinal + 10,
    status: "completed",
    title: null,
    startedAt: at(fileBase.updatedAt, 500),
    completedAt: at(fileBase.updatedAt, 900),
    updatedAt: at(fileBase.updatedAt, 900),
    changes: [
      { operation: "update", path: "src/math.ts" },
      { operation: "add", path: "src/math.test.ts" },
    ],
  });
  const fileEdits = sequenced([
    ...showcase.filter(
      (item) =>
        item.kind !== "event" ||
        ((item.event.type !== "turn-item.updated" ||
          item.event.payload.type !== "approval_request") &&
          item.event.type !== "runtime-request.updated"),
    ),
    fileDone,
    multiFile,
  ]);

  // A proposed plan with its artifact.
  const planId = "plan:rec-showcase:1";
  const runId: string = assistantRunning.event.payload.runId;
  const planMarkdown = "# Plan\n\n1. Add `clamp`\n2. Test it";
  const planItem = turnItemEvent(assistantRunning, {
    ...clone(assistantRunning.event.payload),
    id: "turn-item:plan:1",
    type: "proposed_plan",
    planId,
    markdown: planMarkdown,
    streaming: false,
    status: "completed",
    ordinal: assistantRunning.event.payload.ordinal + 20,
    startedAt: at(occurred, 2_000),
    completedAt: at(occurred, 2_500),
    updatedAt: at(occurred, 2_500),
    messageId: undefined,
    text: undefined,
  });
  delete planItem.event.payload.messageId;
  delete planItem.event.payload.text;
  const planArtifact = eventOf(assistantRunning, "plan.updated", {
    kind: "proposed_plan",
    id: planId,
    threadId: assistantRunning.event.threadId,
    runId,
    nodeId: assistantRunning.event.payload.nodeId,
    status: "completed",
    markdown: planMarkdown,
  });
  const plan = sequenced([...plainChatLike(showcase), planArtifact, planItem]);

  // Subagents: a delegation call and two child cards from the same provider turn.
  const toolTemplate = lastItem(showcase, "dynamic_tool");
  const toolBase: Wire = toolTemplate.event.payload;
  const subagentItem = (suffix: string, status: string, offset: number): Wire =>
    turnItemEvent(toolTemplate, {
      ...derivedItem(toolTemplate, `turn-item:subagent:${suffix}`, toolBase.ordinal + offset, {}),
      type: "subagent",
      status,
      title: `Child ${suffix}`,
      completedAt: status === "completed" ? at(toolBase.updatedAt, offset * 100) : null,
      updatedAt: at(toolBase.updatedAt, offset * 100),
      subagentId: `node:subagent:${suffix}`,
      origin: "app_owned",
      driver: "acpRegistry",
      providerInstanceId: "devReplay",
      childThreadId: null,
      prompt: `Investigate ${suffix}`,
      result: status === "completed" ? `Finished ${suffix}` : null,
    });
  const delegation = turnItemEvent(toolTemplate, {
    ...clone(toolBase),
    id: "turn-item:delegate",
    ordinal: toolBase.ordinal + 1,
    title: null,
    toolName: "mcp__t3-code__delegate_task",
    input: { task: "Investigate a" },
    output: { structuredContent: { taskId: "node:subagent:a" } },
    outputOmitted: undefined,
  });
  delete delegation.event.payload.outputOmitted;
  const sendToUser = turnItemEvent(toolTemplate, {
    ...clone(toolBase),
    id: "turn-item:send-to-user",
    ordinal: toolBase.ordinal + 4,
    title: null,
    toolName: "mcp__t3-code__send_to_user",
    input: { message: "Halfway there" },
    output: { structuredContent: { sentMessage: "Halfway there" } },
  });
  delete sendToUser.event.payload.outputOmitted;
  const subagents = sequenced([
    ...showcase.slice(0, indexOfSequence(showcase, 28) + 1),
    delegation,
    subagentItem("a", "running", 2),
    subagentItem("b", "completed", 3),
    sendToUser,
  ]);

  return [
    {
      name: "plain_chat",
      description: "One prompt and a settled reply (recorded, tool items removed).",
      stream: plainChat,
      checkpoints: [
        { after: plainChat.length, label: "settled" },
        {
          after: plainChat.length,
          label: "zen",
          context: { toolCallVisibility: "zen" },
        },
      ],
    },
    {
      name: "streaming_emoji",
      description:
        "Assistant text streamed as UTF-16 deltas with emoji, a stale offset and an unknown message.",
      stream: streaming,
      checkpoints: [
        { after: streamingCheck, label: "emoji deltas applied" },
        { after: streamingCheck + 2, label: "after resyncs" },
        { after: streaming.length, label: "reply completed" },
      ],
    },
    {
      name: "tool_calls",
      description:
        "Recorded showcase: reasoning, todo list, tool call, edit and a pending approval.",
      stream: showcase,
      checkpoints: [
        { after: indexOfSequence(showcase, 28) + 1, label: "tool call finished mid-turn" },
        { after: indexOfSequence(showcase, 32) + 1, label: "reply streaming" },
        { after: showcase.length, label: "approval pending" },
        {
          after: showcase.length,
          label: "hide all tool calls",
          context: { toolCallVisibility: "hideAll" },
        },
        {
          after: showcase.length,
          label: "hide successful",
          context: { toolCallVisibility: "hideSuccessful" },
        },
        { after: showcase.length, label: "zen", context: { toolCallVisibility: "zen" } },
      ],
    },
    {
      name: "command",
      description: "Recorded command with output, reply and checkpoint.",
      stream: command,
      checkpoints: [
        { after: indexOfSequence(command, 122) + 1, label: "command running" },
        { after: command.length, label: "turn folded" },
        {
          after: command.length,
          label: "turn expanded",
          context: { expandedRunIds: [runIdOf(command)] },
        },
      ],
    },
    {
      name: "file_edits",
      description: "Single and multi-file edits, folded once the run settles.",
      stream: fileEdits,
      checkpoints: [
        {
          after: fileEdits.length,
          label: "edits while working",
          context: { isWorking: true },
        },
        {
          after: fileEdits.length,
          label: "settled",
          context: { isWorking: false, latestRun: null },
        },
      ],
    },
    {
      name: "approval_pending",
      description: "Recorded command approval: pending, then approved and finished.",
      stream: approval,
      checkpoints: [
        { after: indexOfSequence(approval, 62) + 1, label: "approval pending" },
        { after: approval.length, label: "approved and finished" },
      ],
    },
    {
      name: "interrupted",
      description: "Recorded turn stopped by the user.",
      stream: interrupt,
      checkpoints: [{ after: interrupt.length, label: "stopped" }],
    },
    {
      name: "plan",
      description: "A proposed plan item with its plan artifact.",
      stream: plan,
      checkpoints: [{ after: plan.length, label: "plan proposed" }],
    },
    {
      name: "subagent",
      description: "Delegation hidden behind child cards, batched subagent cards, a sent message.",
      stream: subagents,
      checkpoints: [
        { after: subagents.length, label: "children running" },
        {
          after: subagents.length,
          label: "parent idle while children run",
          context: { isWorking: true },
        },
      ],
    },
    {
      name: "unknown_item",
      description: "Unknown turn item and event types are skipped, not errors.",
      stream: unknown,
      checkpoints: [{ after: unknown.length, label: "after unknown items" }],
    },
  ];
}

function runIdOf(stream: ReadonlyArray<Wire>): string {
  const run = stream.find((item) => item.kind === "event" && item.event.type === "run.created");
  return run!.event.payload.id;
}

/** The showcase turn reduced to its prompt and reply. */
function plainChatLike(stream: ReadonlyArray<Wire>): Wire[] {
  return stream.filter(
    (item) =>
      (item.kind !== "event" ||
        item.event.type !== "turn-item.updated" ||
        ["user_message", "assistant_message"].includes(item.event.payload.type)) &&
      !(item.kind === "event" && item.event.type === "runtime-request.updated"),
  );
}
