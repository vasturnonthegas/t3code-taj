// Minimal Chrome DevTools Protocol client over Node's built-in WebSocket.
export class CdpPage {
  #ws;
  #id = 0;
  #pending = new Map();
  #listeners = new Map();

  static async connect(webSocketUrl) {
    const page = new CdpPage();
    page.#ws = new WebSocket(webSocketUrl);
    await new Promise((resolve, reject) => {
      page.#ws.onopen = resolve;
      page.#ws.onerror = () => reject(new Error(`CDP connect failed: ${webSocketUrl}`));
    });
    page.#ws.onmessage = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== undefined) {
        const waiter = page.#pending.get(message.id);
        page.#pending.delete(message.id);
        if (message.error) waiter?.reject(new Error(`${waiter.method}: ${message.error.message}`));
        else waiter?.resolve(message.result);
      } else {
        for (const listener of page.#listeners.get(message.method) ?? []) listener(message.params);
      }
    };
    return page;
  }

  send(method, params = {}) {
    const id = ++this.#id;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject, method });
      this.#ws.send(JSON.stringify({ id, method, params }));
    });
  }

  on(method, listener) {
    if (!this.#listeners.has(method)) this.#listeners.set(method, new Set());
    this.#listeners.get(method).add(listener);
  }

  /** Evaluates `expression` in the page and returns its JSON-serializable value. */
  async evaluate(expression, { awaitPromise = true } = {}) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise,
      returnByValue: true,
    });
    if (exceptionDetails) {
      throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    }
    return result.value;
  }

  close() {
    this.#ws.close();
  }
}

/** Lists page targets from the DevTools HTTP endpoint. */
export const listPages = async (port) => {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(2_000),
  });
  return (await response.json()).filter((target) => target.type === "page");
};
