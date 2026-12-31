import assert from "node:assert/strict";
import { test } from "bun:test";

import {
  PLUGIN_ID,
  SERVER_NAME,
  createHueLightsMcpPlugin,
} from "./index.ts";
import { FakePluginContext, FakeScheduler, flushAsync } from "./test_support.ts";

test("plugin registers hue-lights remote server and reloads only on URL changes", async () => {
  const scheduler = new FakeScheduler();
  const answers: Array<string | null> = [
    null,
    "http://127.0.0.1:6101/mcp",
    "http://127.0.0.1:6101/mcp",
    "http://127.0.0.1:6202/mcp",
    null,
  ];
  const plugin = createHueLightsMcpPlugin({
    resolveUrl: async () => answers.shift() ?? null,
    retryDelayMs: 100,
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
  let resolveInFlight: ((url: string | null) => void) | undefined;
  const plugin = createHueLightsMcpPlugin({
    resolveUrl: (signal) => {
      capturedSignal = signal;
      return new Promise((resolve) => {
        resolveInFlight = resolve;
      });
    },
    retryDelayMs: 100,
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

  resolveInFlight?.("http://127.0.0.1:7777/mcp");
  await flushAsync();
  assert.equal(context.mcp.reloadCalls, 0);
  assert.equal(context.mcp.editor.servers.size, 0);
  assert.equal(scheduler.tasks.length, 0);

  await cleanup();
  assert.equal(context.mcp.disposeCalls, 1);
});
