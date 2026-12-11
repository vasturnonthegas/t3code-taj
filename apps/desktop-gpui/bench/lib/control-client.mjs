// Client for the GPUI debug control socket: newline-delimited JSON over a Unix domain socket.
// Protocol: apps/desktop-gpui/docs/control-socket.md.
import * as NodeNet from "node:net";

export const PROTOCOL_VERSION = 1;
const MAX_LINE_BYTES = 16 * 1024 * 1024;

export class ControlError extends Error {
  constructor({ code, message, details }, cmd) {
    super(`${cmd}: ${code}: ${message}`);
    this.name = "ControlError";
    this.code = code;
    this.details = details;
  }
}

/** Splits a byte stream into lines; a line may span chunks and a chunk may hold several lines. */
export class LineSplitter {
  #pending = "";
  /** Returns the complete lines in `chunk` (without the newline); keeps the remainder. */
  push(chunk) {
    this.#pending += chunk;
    const lines = this.#pending.split("\n");
    this.#pending = lines.pop();
    if (this.#pending.length > MAX_LINE_BYTES) throw new Error("control socket line too long");
    return lines.filter((line) => line.length > 0);
  }
}

export class ControlClient {
  #socket;
  #nextId = 1;
  #pending = new Map();
  #closedWith = null;
  hello = null;

  /** Connects, then resolves once the server's hello line has arrived and has a known protocol. */
  static async connect(path, { helloTimeoutMs = 5_000 } = {}) {
    const client = new ControlClient();
    client.#socket = NodeNet.createConnection(path);
    client.#socket.setEncoding("utf8");
    await new Promise((resolve, reject) => {
      client.#socket.once("connect", resolve);
      client.#socket.once("error", reject);
    });
    const helloSeen = new Promise((resolve, reject) => {
      client.#onHello = { resolve, reject };
    });
    const splitter = new LineSplitter();
    client.#socket.on("data", (chunk) => {
      try {
        for (const line of splitter.push(chunk)) client.#handleLine(line);
      } catch (error) {
        client.#fail(error);
      }
    });
    client.#socket.on("close", () => client.#fail(new Error("control socket closed")));
    client.#socket.on("error", (error) => client.#fail(error));
    const timer = setTimeout(
      () => client.#fail(new Error(`no hello from control socket within ${helloTimeoutMs} ms`)),
      helloTimeoutMs,
    );
    try {
      await helloSeen;
    } finally {
      clearTimeout(timer);
    }
    return client;
  }

  #onHello = null;

  #handleLine(line) {
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      throw new Error(`control socket sent invalid JSON: ${line.slice(0, 120)}`);
    }
    if (message.event === "hello") {
      if (message.protocol !== PROTOCOL_VERSION) {
        throw new Error(
          `control socket speaks protocol ${message.protocol}, this client speaks ${PROTOCOL_VERSION}`,
        );
      }
      this.hello = message;
      this.#onHello?.resolve();
      return;
    }
    const waiter = this.#pending.get(message.id);
    if (!waiter) return;
    this.#pending.delete(message.id);
    clearTimeout(waiter.timer);
    if (message.ok) waiter.resolve(message.result);
    else
      waiter.reject(
        new ControlError(
          message.error ?? { code: "internal", message: "no error body" },
          waiter.cmd,
        ),
      );
  }

  #fail(error) {
    if (this.#closedWith) return;
    this.#closedWith = error;
    this.#onHello?.reject(error);
    for (const waiter of this.#pending.values()) {
      clearTimeout(waiter.timer);
      waiter.reject(error);
    }
    this.#pending.clear();
    this.#socket.destroy();
  }

  /** Sends one command; resolves with `result` or rejects with a ControlError / transport error. */
  request(cmd, params, { timeoutMs = 60_000 } = {}) {
    if (this.#closedWith) return Promise.reject(this.#closedWith);
    const id = this.#nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        reject(new Error(`${cmd}: no response within ${timeoutMs} ms`));
      }, timeoutMs);
      this.#pending.set(id, { resolve, reject, timer, cmd });
      const line = JSON.stringify(params === undefined ? { id, cmd } : { id, cmd, params });
      this.#socket.write(`${line}\n`);
    });
  }

  close() {
    this.#fail(new Error("control client closed"));
  }
}
