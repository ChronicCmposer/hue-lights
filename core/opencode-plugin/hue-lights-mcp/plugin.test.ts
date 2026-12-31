import assert from "node:assert/strict";
import { test } from "bun:test";

import type {
  MdnsService,
  ResolveMdnsServiceOptions,
} from "libmcp-opencode";
import {
  PLUGIN_ID,
  SERVER_NAME,
  createHueLightsMcpPlugin,
  MCP_PROTOCOL,
} from "./index.ts";
import {
  EXPECTED_TXT,
  INSTANCE_NAME,
  SERVICE_TYPE,
  buildLoopbackMcpUrl,
} from "./discovery.ts";
import { FakePluginContext, FakeScheduler, flushAsync } from "./test_support.ts";

function fakeService(port: number): MdnsService {
  return {
    serviceType: SERVICE_TYPE,
    instanceName: INSTANCE_NAME,
    instanceFullName: `${INSTANCE_NAME}.${SERVICE_TYPE}`,
    hostname: "hue-host.local",
    port,
    addresses: ["192.168.1.42"],
    txt: { ...EXPECTED_TXT },
    txtEntries: ["path=/mcp", "v=1"],
  };
}

test("plugin registers hue-lights remote server and reloads only on URL changes", async () => {
  const scheduler = new FakeScheduler();
  const answers: Array<MdnsService | null> = [
    null,
    fakeService(6101),
    fakeService(6101),
    fakeService(6202),
    null,
  ];
  const plugin = createHueLightsMcpPlugin({
    resolveService: async () => answers.shift() ?? null,
    retryIntervalMs: 100,
    refreshIntervalMs: 300,
    scheduler,
  });
  const context = new FakePluginContext();

  assert.equal(plugin.id, PLUGIN_ID);
  const cleanup = await plugin.setup(context);
  assert.equal(context.mcp.transformCalls, 1);
  assert.equal(context.mcp.reloadCalls, 0);
  assert.equal(context.mcp.editor.servers.size, 0);

  await flushAsync();
  assert.equal(scheduler.tasks.length, 1);
  assert.equal(scheduler.tasks[0].delayMs, 100);
  assert.equal(context.mcp.editor.servers.size, 0);

  await scheduler.runNext();
  assert.equal(context.mcp.reloadCalls, 1);
  assert.deepEqual(context.mcp.editor.get(SERVER_NAME), {
    type: "remote",
    url: "http://127.0.0.1:6101/mcp",
    protocol: "2026-07-28",
  });
  assert.equal(scheduler.tasks[0].delayMs, 300);

  await scheduler.runNext();
  assert.equal(context.mcp.reloadCalls, 1);
  assert.deepEqual(context.mcp.editor.get(SERVER_NAME), {
    type: "remote",
    url: "http://127.0.0.1:6101/mcp",
    protocol: "2026-07-28",
  });
  assert.equal(scheduler.tasks[0].delayMs, 300);

  await scheduler.runNext();
  assert.equal(context.mcp.reloadCalls, 2);
  assert.deepEqual(context.mcp.editor.get(SERVER_NAME), {
    type: "remote",
    url: "http://127.0.0.1:6202/mcp",
    protocol: "2026-07-28",
  });

  await scheduler.runNext();
  assert.equal(context.mcp.reloadCalls, 3);
  assert.equal(context.mcp.editor.servers.size, 0);
  assert.equal(scheduler.tasks[0].delayMs, 100);

  await cleanup();
  assert.equal(context.mcp.disposeCalls, 1);
  assert.equal(scheduler.tasks.length, 0);
});

test("plugin cleanup stops in-flight discovery and disposes the transform registration", async () => {
  const scheduler = new FakeScheduler();
  let capturedSignal: AbortSignal | undefined;
  let resolveInFlight: ((service: MdnsService | null) => void) | undefined;
  const plugin = createHueLightsMcpPlugin({
    resolveService: (options) => {
      capturedSignal = options.signal;
      return new Promise((resolve) => {
        resolveInFlight = resolve;
      });
    },
    retryIntervalMs: 100,
    refreshIntervalMs: 300,
    scheduler,
  });
  const context = new FakePluginContext();

  const cleanup = await plugin.setup(context);
  await flushAsync();
  assert.ok(capturedSignal);
  assert.equal(capturedSignal?.aborted, false);

  await cleanup();
  assert.equal(capturedSignal?.aborted, true);
  assert.equal(context.mcp.disposeCalls, 1);

  resolveInFlight?.(fakeService(7777));
  await flushAsync();
  assert.equal(context.mcp.reloadCalls, 0);
  assert.equal(context.mcp.editor.servers.size, 0);
  assert.equal(scheduler.tasks.length, 0);

  await cleanup();
  assert.equal(context.mcp.disposeCalls, 1);
});

test("discovery config passes Hue identity, expected TXT, and loopback URL", async () => {
  const scheduler = new FakeScheduler();
  const context = new FakePluginContext();
  let seen: ResolveMdnsServiceOptions | undefined;
  const plugin = createHueLightsMcpPlugin({
    resolveService: async (options) => {
      seen = options;
      return { ...fakeService(41234), addresses: ["10.20.30.40"] };
    },
    lookupTimeoutMs: 50,
    retryIntervalMs: 25,
    refreshIntervalMs: 250,
    scheduler,
  });

  const cleanup = await plugin.setup(context);
  await flushAsync();

  assert.ok(seen);
  assert.equal(seen.serviceType, SERVICE_TYPE);
  assert.equal(seen.serviceType, "_hue-lights-mcp._tcp.local.");
  assert.equal(seen.instanceName, INSTANCE_NAME);
  assert.equal(seen.instanceName, "Hue Lights MCP");
  assert.deepEqual(seen.expectedTxt, { path: "/mcp", v: "1" });
  assert.equal(seen.timeoutMs, 50);
  assert.equal(context.mcp.reloadCalls, 1);
  assert.deepEqual(context.mcp.editor.get(SERVER_NAME), {
    type: "remote",
    url: "http://127.0.0.1:41234/mcp",
    protocol: MCP_PROTOCOL,
  });
  assert.equal(MCP_PROTOCOL, "2026-07-28");
  assert.equal(scheduler.tasks[0].delayMs, 250);
  await cleanup();
});

test("loopback URL builder accepts SRV ports and rejects invalid ports", () => {
  assert.equal(buildLoopbackMcpUrl(41234), "http://127.0.0.1:41234/mcp");
  assert.equal(buildLoopbackMcpUrl(65535), "http://127.0.0.1:65535/mcp");
  for (const port of [0, -1, 65536, 1.5, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.throws(() => buildLoopbackMcpUrl(port));
  }
});
