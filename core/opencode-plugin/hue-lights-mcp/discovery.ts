export const DEFAULT_RETRY_DELAY_MS = 5_000;
export const DEFAULT_REFRESH_INTERVAL_MS = 30_000;

export interface DiscoveryScheduler {
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface ServiceDiscoveryOptions {
  resolve: (signal: AbortSignal) => Promise<string | null>;
  onChange: (url: string | null) => void | Promise<void>;
  retryDelayMs?: number;
  refreshIntervalMs?: number;
  scheduler?: DiscoveryScheduler;
}

const defaultScheduler: DiscoveryScheduler = {
  setTimeout: (callback, ms) => setTimeout(callback, ms),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export class ServiceDiscovery {
  private readonly resolveUrl: (signal: AbortSignal) => Promise<string | null>;
  private readonly onChange: (url: string | null) => void | Promise<void>;
  private readonly retryDelayMs: number;
  private readonly refreshIntervalMs: number;
  private readonly scheduler: DiscoveryScheduler;
  private currentUrl: string | null = null;
  private timer: unknown;
  private controller: AbortController | undefined;
  private stopped = true;
  private generation = 0;

  constructor(options: ServiceDiscoveryOptions) {
    this.resolveUrl = options.resolve;
    this.onChange = options.onChange;
    this.retryDelayMs = options.retryDelayMs ?? DEFAULT_RETRY_DELAY_MS;
    this.refreshIntervalMs =
      options.refreshIntervalMs ?? DEFAULT_REFRESH_INTERVAL_MS;
    this.scheduler = options.scheduler ?? defaultScheduler;
  }

  get url(): string | null {
    return this.currentUrl;
  }

  start(): void {
    if (!this.stopped) return;
    this.stopped = false;
    void this.run();
  }

  stop(): void {
    this.stopped = true;
    this.generation += 1;
    if (this.timer !== undefined) {
      this.scheduler.clearTimeout(this.timer);
      this.timer = undefined;
    }
    this.controller?.abort();
    this.controller = undefined;
  }

  private schedule(delayMs: number): void {
    if (this.stopped) return;
    const generation = this.generation;
    this.timer = this.scheduler.setTimeout(() => {
      this.timer = undefined;
      if (this.stopped || generation !== this.generation) return;
      void this.run();
    }, delayMs);
  }

  private async run(): Promise<void> {
    if (this.stopped) return;
    const generation = this.generation;
    const controller = new AbortController();
    this.controller = controller;
    let nextUrl: string | null = null;
    try {
      nextUrl = (await this.resolveUrl(controller.signal)) ?? null;
    } catch {
      nextUrl = null;
    }
    if (this.controller === controller) this.controller = undefined;
    if (this.stopped || generation !== this.generation) return;
    if (nextUrl !== this.currentUrl) {
      const previousUrl = this.currentUrl;
      this.currentUrl = nextUrl;
      try {
        await this.onChange(nextUrl);
      } catch {
        this.currentUrl = previousUrl;
        this.schedule(this.retryDelayMs);
        return;
      }
      if (this.stopped || generation !== this.generation) return;
    }
    this.schedule(
      this.currentUrl === null ? this.retryDelayMs : this.refreshIntervalMs,
    );
  }
}
