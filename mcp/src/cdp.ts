/**
 * A small Chrome DevTools Protocol client over Node's built-in WebSocket.
 *
 * One socket to the browser endpoint; page commands travel on it with a
 * `sessionId` (flattened sessions), which is the mode Feather's CDP server
 * supports.
 */

/** The browser answered a command with an error. */
export class CdpError extends Error {
  constructor(
    message: string,
    readonly method: string,
    readonly code: number | undefined
  ) {
    super(message);
    this.name = "CdpError";
  }
}

/** A command got no answer in time. The browser may still be working on it. */
export class CdpTimeoutError extends Error {
  constructor(
    readonly method: string,
    readonly timeoutMs: number
  ) {
    super(`${method} got no answer within ${timeoutMs} ms`);
    this.name = "CdpTimeoutError";
  }
}

/** The connection is gone: the browser exited or was stopped. */
export class CdpClosedError extends Error {
  constructor(message = "The connection to Feather is closed") {
    super(message);
    this.name = "CdpClosedError";
  }
}

interface Pending {
  method: string;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
}

interface WireReply {
  id?: number;
  result?: unknown;
  error?: { code?: number; message?: string };
}

export interface SendOptions {
  sessionId?: string;
  timeoutMs?: number;
}

export class CdpConnection {
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();
  private closed = false;
  private readonly closeListeners: Array<() => void> = [];

  private constructor(
    private readonly socket: WebSocket,
    private readonly defaultTimeoutMs: number
  ) {
    socket.addEventListener("message", event => this.onMessage(event.data));
    socket.addEventListener("close", () => this.onClosed());
    socket.addEventListener("error", () => this.onClosed());
  }

  static connect(url: string, connectTimeoutMs: number, defaultTimeoutMs: number): Promise<CdpConnection> {
    return new Promise((resolve, reject) => {
      let settled = false;
      const socket = new WebSocket(url);
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        try {
          socket.close();
        } catch {
          // Nothing to close.
        }
        reject(new Error(`Could not connect to Feather at ${url} within ${connectTimeoutMs} ms`));
      }, connectTimeoutMs);
      socket.addEventListener("open", () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(new CdpConnection(socket, defaultTimeoutMs));
      });
      socket.addEventListener("error", () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(new Error(`Could not connect to Feather at ${url}`));
      });
    });
  }

  get isClosed(): boolean {
    return this.closed;
  }

  onClose(listener: () => void): void {
    if (this.closed) listener();
    else this.closeListeners.push(listener);
  }

  send<T = Record<string, unknown>>(method: string, params: object = {}, options: SendOptions = {}): Promise<T> {
    if (this.closed) return Promise.reject(new CdpClosedError());
    const id = this.nextId++;
    const timeoutMs = options.timeoutMs ?? this.defaultTimeoutMs;
    const message: Record<string, unknown> = { id, method, params };
    if (options.sessionId) message.sessionId = options.sessionId;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new CdpTimeoutError(method, timeoutMs));
      }, timeoutMs);
      this.pending.set(id, { method, resolve: resolve as (value: unknown) => void, reject, timer });
      try {
        this.socket.send(JSON.stringify(message));
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(new CdpClosedError(`Could not send ${method} to Feather: ${String(error)}`));
      }
    });
  }

  close(): void {
    if (this.closed) return;
    try {
      this.socket.close();
    } catch {
      // Already gone.
    }
    this.onClosed();
  }

  private onMessage(data: unknown): void {
    if (typeof data !== "string") return;
    let reply: WireReply;
    try {
      reply = JSON.parse(data) as WireReply;
    } catch {
      return;
    }
    // Events (no id) are not needed: every command this server uses is answered when its work is done.
    if (typeof reply.id !== "number") return;
    const waiting = this.pending.get(reply.id);
    if (!waiting) return;
    this.pending.delete(reply.id);
    clearTimeout(waiting.timer);
    if (reply.error) {
      waiting.reject(new CdpError(reply.error.message ?? "Unknown browser error", waiting.method, reply.error.code));
    } else {
      waiting.resolve(reply.result ?? {});
    }
  }

  private onClosed(): void {
    if (this.closed) return;
    this.closed = true;
    for (const [, waiting] of this.pending) {
      clearTimeout(waiting.timer);
      waiting.reject(new CdpClosedError());
    }
    this.pending.clear();
    for (const listener of this.closeListeners.splice(0)) {
      try {
        listener();
      } catch {
        // A listener's failure must not stop the others.
      }
    }
  }
}
