import {
  createMcpDiscoveryPlugin,
  type McpDiscoveryPlugin,
  type ResolveMcpService,
  type TimerScheduler,
} from "libmcp-opencode";

export const SERVER_NAME = "hue-lights";
export const SERVICE_TYPE = "_hue-lights-mcp._tcp.local.";
export const INSTANCE_NAME = "Hue Lights MCP";
export const EXPECTED_PATH = "/mcp";
export const EXPECTED_VERSION = "1";
export const EXPECTED_TXT: Record<string, string> = {
  path: EXPECTED_PATH,
  v: EXPECTED_VERSION,
};

export interface HueDiscoveryOptions {
  resolveService?: ResolveMcpService;
  lookupTimeoutMs?: number;
  retryIntervalMs?: number;
  refreshIntervalMs?: number;
  scheduler?: TimerScheduler;
}

export function buildLoopbackMcpUrl(port: number): string {
  if (!Number.isInteger(port) || port <= 0 || port > 65535) {
    throw new Error("invalid SRV port");
  }
  return `http://127.0.0.1:${port}${EXPECTED_PATH}`;
}

export function createHueLightsDiscoveryPlugin(
  options: HueDiscoveryOptions = {},
): McpDiscoveryPlugin {
  return createMcpDiscoveryPlugin({
    serverName: SERVER_NAME,
    serviceType: SERVICE_TYPE,
    instanceName: INSTANCE_NAME,
    expectedTxt: { ...EXPECTED_TXT },
    buildUrl: (service) => buildLoopbackMcpUrl(service.port),
    lookupTimeoutMs: options.lookupTimeoutMs,
    retryIntervalMs: options.retryIntervalMs,
    refreshIntervalMs: options.refreshIntervalMs,
    scheduler: options.scheduler,
    resolveService: options.resolveService,
  });
}
