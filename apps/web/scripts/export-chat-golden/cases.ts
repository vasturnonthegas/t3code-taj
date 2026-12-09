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

  const ported = portedCases(command, toolTemplate);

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
    ...ported,
  ];
}

/**
 * Scenarios from `MessagesTimeline.logic.test.ts` and `session-logic.test.ts`, built on the
 * recorded command turn: steer, compaction, failure, answered question, viewed image and a
 * superseded attempt.
 */
function portedCases(command: ReadonlyArray<Wire>, toolTemplate: Wire): ChatCase[] {
  const byType = (type: string) => lastItem(command, type);
  const commandDone = byType("command_execution");
  const commandItem: Wire = commandDone.event.payload;
  const userItem: Wire = byType("user_message").event.payload;
  const runId: string = commandItem.runId;
  const done: string = commandItem.completedAt;
  const replyIndex = indexOfSequence(command, 126);
  const turnFields = (ordinal: number, offset: number, status = "completed"): Wire => ({
    threadId: commandItem.threadId,
    runId,
    nodeId: commandItem.nodeId,
    providerThreadId: commandItem.providerThreadId,
    providerTurnId: commandItem.providerTurnId,
    nativeItemRef: null,
    parentItemId: null,
    ordinal,
    status,
    title: null,
    startedAt: at(done, offset),
    completedAt: status === "completed" ? at(done, offset + 200) : null,
    updatedAt: at(done, status === "completed" ? offset + 200 : offset),
  });
  const item = (payload: Wire) => turnItemEvent(commandDone, payload);
  const event = (type: string, payload: Wire, tag: string) => {
    const built = eventOf(commandDone, type, payload);
    built.event.id = `${built.event.id}:${tag}`;
    built.event.occurredAt = at(done, 50);
    return built;
  };

  /** The command turn with `extra` spliced in before the reply; later items move past them. */
  const commandWith = (
    extra: ReadonlyArray<Wire>,
    tail: (item: Wire) => Wire | null = (item) => item,
  ): Wire[] =>
    sequenced([
      ...command.slice(0, replyIndex),
      ...extra,
      ...command.slice(replyIndex).flatMap((original) => {
        const next = tail(clone(original));
        if (next === null) return [];
        if (next.kind === "event" && next.event.type === "turn-item.updated") {
          next.event.payload.ordinal += 100;
        }
        return [next];
      }),
    ]);

  const steer = commandWith([
    item({
      ...clone(userItem),
      ...turnFields(1_000_003, 50),
      id: "turn-item:steer",
      messageId: "steer-msg",
      inputIntent: "steer",
      text: "Also run the tests",
    }),
    item({
      ...clone(commandItem),
      ...turnFields(1_000_004, 100),
      id: `${commandItem.id}:tests`,
      nodeId: commandItem.nodeId,
    }),
  ]);

  const compactionItem = (status: string) =>
    item({
      ...turnFields(1_000_003, 50, status),
      id: "turn-item:compaction",
      type: "compaction",
      driver: null,
      ...(status === "completed" ? { beforeTokenCount: 182_000, afterTokenCount: 41_000 } : {}),
    });
  const compaction = commandWith([compactionItem("running"), compactionItem("completed")]);

  const failedStatus = (original: Wire): Wire | null => {
    if (original.kind !== "event") return original;
    const { type, payload } = original.event;
    if (type === "message.updated") return null;
    if (type === "turn-item.updated" && payload.type === "assistant_message") return null;
    if (type === "run.updated" || type === "run-attempt.updated") {
      if (payload.status === "completed") payload.status = "failed";
    }
    return original;
  };
  const failed = commandWith(
    [
      item({
        ...turnFields(1_000_003, 50),
        id: "turn-item:error",
        type: "error",
        failure: {
          class: "provider_error",
          message: "Upstream overloaded",
          code: "overloaded",
          retryable: true,
        },
      }),
    ],
    failedStatus,
  );

  const question = commandWith([
    item({
      ...turnFields(1_000_003, 50),
      id: "turn-item:question",
      type: "user_input_request",
      requestId: "request:scope",
      questions: [
        {
          id: "scope",
          header: "Scope",
          question: "Which files should change?",
          options: [
            { label: "All", description: "Every file" },
            { label: "Source", description: "Only src" },
          ],
        },
      ],
      questionAnswer: {
        requestId: "request:scope",
        answers: { scope: "All" },
        attachmentsByQuestionId: {},
      },
    }),
  ]);

  const toolBase = clone(toolTemplate.event.payload);
  delete toolBase.outputOmitted;
  const viewedImage = commandWith([
    item({
      ...toolBase,
      ...turnFields(1_000_003, 50),
      id: "turn-item:view-image",
      toolName: "Read",
      input: { file_path: "/repo/screenshots/home.png" },
      viewedImagePath: "/repo/screenshots/home.png",
    }),
  ]);

  const attemptRunning: Wire = command[indexOfSequence(command, 117)]!.event.payload;
  const rootNode: Wire = command[indexOfSequence(command, 118)]!.event.payload;
  const secondRoot = `${rootNode.id}:attempt-2`;
  const secondAttempt = `${attemptRunning.id}:2`;
  const runRunning: Wire = command[indexOfSequence(command, 116)]!.event.payload;
  const reply: Wire = byType("assistant_message").event.payload;
  const superseded = sequenced([
    ...command.slice(0, indexOfSequence(command, 125) + 1),
    event("run-attempt.updated", { ...clone(attemptRunning), status: "superseded" }, "a1"),
    event(
      "run-attempt.created",
      {
        ...clone(attemptRunning),
        id: secondAttempt,
        attemptOrdinal: 2,
        rootNodeId: secondRoot,
        reason: "steering_restart",
        status: "running",
        startedAt: at(done, 60),
      },
      "a2",
    ),
    event(
      "node.updated",
      { ...clone(rootNode), id: secondRoot, rootNodeId: secondRoot, startedAt: at(done, 60) },
      "n2",
    ),
    event("run.updated", { ...clone(runRunning), activeAttemptId: secondAttempt }, "r2"),
    item({
      ...clone(reply),
      ...turnFields(1_000_103, 80, "running"),
      id: `${reply.id}:attempt-2`,
      nodeId: secondRoot,
      providerTurnId: null,
      streaming: true,
      text: "Restarting with the steer",
    }),
  ]);
  const firstAttempt: string = attemptRunning.id;

  const settledAndExpanded = (stream: ReadonlyArray<Wire>) => [
    { after: stream.length, label: "settled" },
    { after: stream.length, label: "turn expanded", context: { expandedRunIds: [runId] } },
  ];
  return [
    {
      name: "steer",
      description:
        "A steer mid-turn splits the settled turn's work (MessagesTimeline steer cases).",
      stream: steer,
      checkpoints: settledAndExpanded(steer),
    },
    {
      name: "context_compaction",
      description: "A running then finished context compaction with token counts.",
      stream: compaction,
      checkpoints: [
        { after: replyIndex + 1, label: "compacting", context: { isWorking: true } },
        ...settledAndExpanded(compaction),
      ],
    },
    {
      name: "failed_turn",
      description: "A provider error ends the turn as failed (failed turn transcript cases).",
      stream: failed,
      checkpoints: settledAndExpanded(failed),
    },
    {
      name: "answered_question",
      description: "An answered question keeps its own row outside the turn fold.",
      stream: question,
      checkpoints: settledAndExpanded(question),
    },
    {
      name: "viewed_image",
      description: "An image the agent viewed shows outside its collapsed tool group.",
      stream: viewedImage,
      checkpoints: [
        ...settledAndExpanded(viewedImage),
        { after: viewedImage.length, label: "zen", context: { toolCallVisibility: "zen" } },
      ],
    },
    {
      name: "superseded_attempt",
      description: "Output of a superseded attempt folds within the still-running run.",
      stream: superseded,
      checkpoints: [
        { after: superseded.length, label: "second attempt running" },
        {
          after: superseded.length,
          label: "superseded attempt expanded",
          context: { expandedAttemptIds: [firstAttempt] },
        },
      ],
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
