import {
  cleanupSessionAutomations,
  automationInstruction,
  isMatchingHueAutomation,
  type AutomationService,
} from "./automation.ts";
import {
  createHueLightsDiscoveryPlugin,
  type HueDiscoveryOptions,
} from "./discovery.ts";

export { MCP_PROTOCOL } from "libmcp-opencode";
export { SERVER_NAME } from "./discovery.ts";
export const PLUGIN_ID = "hue-lights-mcp";

export interface McpEditor {
  set(name: string, config: Record<string, unknown>): void;
  remove(name: string): void;
}

export interface McpRegistration {
  dispose?: () => Promise<void> | void;
}

export interface SessionSystemPart {
  type: "text";
  text: string;
}

export interface SessionContextEvent {
  sessionID: string;
  system: SessionSystemPart[];
}

export interface SessionHookRegistration {
  dispose?: () => Promise<void> | void;
}

export interface SessionDeletedEvent {
  type: string;
  data?: { sessionID?: unknown };
  location?: { directory?: unknown };
}

export interface EventSubscriptionOptions {
  types?: readonly string[];
  signal?: AbortSignal;
}

export interface PluginContext {
  mcp: {
    transform: (
      callback: (editor: McpEditor) => void,
    ) => Promise<McpRegistration | void>;
    reload: () => Promise<void> | void;
  };
  location: { directory: string };
  session: {
    hook(
      name: "context",
      callback: (event: SessionContextEvent) => Promise<void> | void,
    ): Promise<SessionHookRegistration | void>;
  };
  experimental: {
    automation: AutomationService;
  };
  event: {
    subscribe(
      options?: EventSubscriptionOptions,
    ): AsyncIterable<SessionDeletedEvent>;
  };
}

export type PluginDependencies = HueDiscoveryOptions;

function deletedDirectory(
  event: SessionDeletedEvent,
  context: PluginContext,
): string | undefined {
  const fromEvent = event.location?.directory;
  if (typeof fromEvent === "string" && fromEvent.length > 0) return fromEvent;
  if (context.location.directory.length > 0) return context.location.directory;
  return undefined;
}

export function createHueLightsMcpPlugin(
  overrides: Partial<PluginDependencies> = {},
) {
  const discoveryPlugin = createHueLightsDiscoveryPlugin(overrides);
  return {
    id: PLUGIN_ID,
    async setup(ctx: PluginContext): Promise<() => Promise<void>> {
      let disposed = false;
      let hookRegistration: SessionHookRegistration | void;
      let stopEvents: (() => Promise<void>) | undefined;
      const stopDiscovery = await discoveryPlugin.setup(ctx);
      try {
        hookRegistration = await ctx.session.hook("context", async (event) => {
          if (disposed) return;
          const sessionID = event?.sessionID;
          if (typeof sessionID !== "string" || sessionID.length === 0) return;
          if (!Array.isArray(event.system)) return;
          let entries: unknown;
          try {
            entries = await ctx.experimental.automation.list({ sessionID });
          } catch {
            return;
          }
          if (!Array.isArray(entries)) return;
          if (entries.some((entry) => isMatchingHueAutomation(entry, sessionID))) {
            return;
          }
          event.system.push({
            type: "text",
            text: automationInstruction(sessionID),
          });
        });
      } catch {
        hookRegistration = undefined;
      }
      try {
        const controller = new AbortController();
        const iterator = ctx.event
          .subscribe({ types: ["session.deleted"], signal: controller.signal })
          [Symbol.asyncIterator]();
        let stopped = false;
        const loop = (async () => {
          try {
            for (;;) {
              const result = await iterator.next();
              if (result.done) break;
              if (disposed || stopped) break;
              const event = result.value;
              if (event?.type !== "session.deleted") continue;
              const deleted = event.data?.sessionID;
              if (typeof deleted !== "string" || deleted.length === 0) {
                continue;
              }
              await cleanupSessionAutomations(
                ctx.experimental.automation,
                deleted,
                deletedDirectory(event, ctx),
              );
            }
          } catch {
          }
        })();
        stopEvents = async () => {
          if (stopped) return;
          stopped = true;
          controller.abort();
          try {
            await iterator.return?.();
          } catch {
          }
          await loop;
        };
      } catch {
        stopEvents = undefined;
      }
      return async () => {
        if (disposed) return;
        disposed = true;
        await stopDiscovery();
        const currentHook = hookRegistration;
        hookRegistration = undefined;
        if (
          currentHook &&
          typeof currentHook === "object" &&
          currentHook.dispose
        ) {
          await currentHook.dispose();
        }
        const currentStopEvents = stopEvents;
        stopEvents = undefined;
        if (currentStopEvents) await currentStopEvents();
      };
    },
  };
}

export default createHueLightsMcpPlugin();
