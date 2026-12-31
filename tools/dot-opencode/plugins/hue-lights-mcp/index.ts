import {
  DEFAULT_REFRESH_INTERVAL_MS,
  DEFAULT_RETRY_DELAY_MS,
  ServiceDiscovery,
  type DiscoveryScheduler,
} from "./discovery.ts";
import { resolveHueLightsMcp } from "./resolver.ts";

export const PLUGIN_ID = "hue-lights-mcp";
export const SERVER_NAME = "hue-lights";
export const MCP_PROTOCOL = "2026-07-28";

export interface McpEditor {
  set(name: string, config: Record<string, unknown>): void;
  remove(name: string): void;
}

export interface McpRegistration {
  dispose?: () => Promise<void> | void;
}

export interface PluginContext {
  mcp: {
    transform: (
      callback: (editor: McpEditor) => void,
    ) => Promise<McpRegistration | void>;
    reload: () => Promise<void> | void;
  };
}

export interface PluginDependencies {
  resolveUrl: (signal: AbortSignal) => Promise<string | null>;
  retryDelayMs: number;
  refreshIntervalMs: number;
  scheduler: DiscoveryScheduler;
}

export function createHueLightsMcpPlugin(
  overrides: Partial<PluginDependencies> = {},
) {
  const resolveUrl =
    overrides.resolveUrl ??
    ((signal: AbortSignal) => resolveHueLightsMcp({ signal }));
  const retryDelayMs = overrides.retryDelayMs ?? DEFAULT_RETRY_DELAY_MS;
  const refreshIntervalMs =
    overrides.refreshIntervalMs ?? DEFAULT_REFRESH_INTERVAL_MS;
  const scheduler = overrides.scheduler;
  return {
    id: PLUGIN_ID,
    async setup(ctx: PluginContext): Promise<() => Promise<void>> {
      let disposed = false;
      let registration: McpRegistration | void;
      const discovery = new ServiceDiscovery({
        resolve: resolveUrl,
        onChange: async () => {
          if (disposed) return;
          await ctx.mcp.reload();
        },
        retryDelayMs,
        refreshIntervalMs,
        scheduler,
      });
      registration = await ctx.mcp.transform((editor) => {
        const url = discovery.url;
        if (url === null) {
          editor.remove(SERVER_NAME);
          return;
        }
        editor.set(SERVER_NAME, {
          type: "remote",
          url,
          protocol: MCP_PROTOCOL,
        });
      });
      discovery.start();
      return async () => {
        if (disposed) return;
        disposed = true;
        discovery.stop();
        const current = registration;
        registration = undefined;
        if (current && typeof current === "object" && current.dispose) {
          await current.dispose();
        }
      };
    },
  };
}

export default createHueLightsMcpPlugin();
