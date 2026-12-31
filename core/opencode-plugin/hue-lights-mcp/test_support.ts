export async function flushAsync(rounds = 50): Promise<void> {
  for (let index = 0; index < rounds; index += 1) {
    await Promise.resolve();
  }
}

export interface ScheduledTask {
  id: number;
  delayMs: number;
  callback: () => void;
}

export class FakeScheduler {
  tasks: ScheduledTask[] = [];
  private nextId = 1;

  setTimeout = (callback: () => void, delayMs: number): unknown => {
    const id = this.nextId;
    this.nextId += 1;
    this.tasks.push({ id, delayMs, callback });
    return id;
  };

  clearTimeout = (handle: unknown): void => {
    const id = handle as number;
    this.tasks = this.tasks.filter((task) => task.id !== id);
  };

  takeNext(): ScheduledTask {
    const task = this.tasks.shift();
    if (!task) throw new Error("no scheduled task");
    return task;
  }

  async runNext(): Promise<ScheduledTask> {
    const task = this.takeNext();
    task.callback();
    await flushAsync();
    return task;
  }
}

export class FakeMcpEditor {
  servers = new Map<string, Record<string, unknown>>();

  set(name: string, config: Record<string, unknown>): void {
    this.servers.set(name, config);
  }

  remove(name: string): void {
    this.servers.delete(name);
  }

  get(name: string): Record<string, unknown> | undefined {
    return this.servers.get(name);
  }
}

export class FakeMcp {
  editor = new FakeMcpEditor();
  transformCalls = 0;
  reloadCalls = 0;
  disposeCalls = 0;
  callback: ((editor: FakeMcpEditor) => void) | undefined;

  async transform(
    callback: (editor: FakeMcpEditor) => void,
  ): Promise<{ dispose: () => Promise<void> }> {
    this.transformCalls += 1;
    this.callback = callback;
    callback(this.editor);
    return {
      dispose: async () => {
        this.disposeCalls += 1;
      },
    };
  }

  async reload(): Promise<void> {
    this.reloadCalls += 1;
    this.callback?.(this.editor);
  }
}

export interface FakeContextEvent {
  sessionID: string;
  system: Array<{ type: "text"; text: string }>;
}

export class FakeSession {
  hookName: string | undefined;
  callback:
    | ((event: FakeContextEvent) => Promise<void> | void)
    | undefined;
  disposeCalls = 0;

  async hook(
    name: string,
    callback: (event: FakeContextEvent) => Promise<void> | void,
  ): Promise<{ dispose: () => Promise<void> }> {
    this.hookName = name;
    this.callback = callback;
    return {
      dispose: async () => {
        this.disposeCalls += 1;
      },
    };
  }

  async context(event: FakeContextEvent): Promise<void> {
    if (!this.callback) throw new Error("context hook not registered");
    await this.callback(event);
  }
}

export class FakeAutomation {
  entries: unknown = [];
  listImpl: ((input: unknown) => Promise<unknown>) | undefined;
  listCalls: Array<unknown> = [];
  deleteCalls: Array<{ automationID: string }> = [];
  deleteErrors = new Map<string, unknown>();

  async list(input?: unknown): Promise<unknown> {
    this.listCalls.push(input);
    if (this.listImpl) return this.listImpl(input);
    return this.entries;
  }

  async delete(input: { automationID: string }): Promise<unknown> {
    this.deleteCalls.push(input);
    const error = this.deleteErrors.get(input.automationID);
    if (error !== undefined) throw error;
    return undefined;
  }
}

export interface FakeSubscriptionOptions {
  types?: readonly string[];
  signal?: AbortSignal;
}

export class FakeEventStream {
  options: FakeSubscriptionOptions | undefined;
  private queue: Array<{ type: string; data?: any; location?: any }> = [];
  private waiters: Array<(result: IteratorResult<any>) => void> = [];
  private closed = false;
  returnCalls = 0;

  constructor(options?: FakeSubscriptionOptions) {
    this.options = options;
    options?.signal?.addEventListener("abort", () => this.close());
  }

  push(event: { type: string; data?: any; location?: any }): void {
    if (this.closed) return;
    const waiter = this.waiters.shift();
    if (waiter) {
      waiter({ done: false, value: event });
      return;
    }
    this.queue.push(event);
  }

  close(): void {
    this.closed = true;
    const waiters = this.waiters;
    this.waiters = [];
    for (const waiter of waiters) {
      waiter({ done: true, value: undefined });
    }
  }

  [Symbol.asyncIterator]() {
    return {
      next: (): Promise<IteratorResult<any>> => {
        const queued = this.queue.shift();
        if (queued) return Promise.resolve({ done: false, value: queued });
        if (this.closed) return Promise.resolve({ done: true, value: undefined });
        return new Promise((resolve) => {
          this.waiters.push(resolve);
        });
      },
      return: async (): Promise<IteratorResult<any>> => {
        this.returnCalls += 1;
        this.close();
        return { done: true, value: undefined };
      },
    };
  }
}

export class FakeEvent {
  streams: FakeEventStream[] = [];

  subscribe(options?: FakeSubscriptionOptions): FakeEventStream {
    const stream = new FakeEventStream(options);
    this.streams.push(stream);
    return stream;
  }

  async emit(event: {
    type: string;
    data?: any;
    location?: any;
  }): Promise<void> {
    for (const stream of this.streams) stream.push(event);
    await flushAsync();
  }
}

export class FakePluginContext {
  mcp = new FakeMcp();
  location = { directory: "/workspace" };
  session = new FakeSession();
  experimental = { automation: new FakeAutomation() };
  event = new FakeEvent();
}
