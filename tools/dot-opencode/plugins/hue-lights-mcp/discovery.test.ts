import assert from "node:assert/strict";
import { test } from "bun:test";

import { ServiceDiscovery } from "./discovery.ts";
import { FakeScheduler, flushAsync } from "./test_support.ts";

test("retries until found then re-resolves periodically and reports URL changes only", async () => {
  const scheduler = new FakeScheduler();
  const answers: Array<string | null> = [
    null,
    null,
    "http://127.0.0.1:1001/mcp",
    "http://127.0.0.1:1001/mcp",
    "http://127.0.0.1:2002/mcp",
    null,
  ];
  const changes: Array<string | null> = [];
  let calls = 0;
  const discovery = new ServiceDiscovery({
    resolve: async () => {
      const answer = answers[calls] ?? null;
      calls += 1;
      return answer;
    },
    onChange: (url) => {
      changes.push(url);
    },
    retryDelayMs: 5_000,
    refreshIntervalMs: 30_000,
    scheduler,
  });

  discovery.start();
  await flushAsync();

  assert.equal(calls, 1);
  assert.deepEqual(changes, []);
  assert.equal(discovery.url, null);
  assert.equal(scheduler.tasks.length, 1);
  assert.equal(scheduler.tasks[0].delayMs, 5_000);

  await scheduler.runNext();
  assert.equal(calls, 2);
  assert.deepEqual(changes, []);
  assert.equal(scheduler.tasks[0].delayMs, 5_000);

  await scheduler.runNext();
  assert.equal(calls, 3);
  assert.deepEqual(changes, ["http://127.0.0.1:1001/mcp"]);
  assert.equal(discovery.url, "http://127.0.0.1:1001/mcp");
  assert.equal(scheduler.tasks[0].delayMs, 30_000);

  await scheduler.runNext();
  assert.equal(calls, 4);
  assert.deepEqual(changes, ["http://127.0.0.1:1001/mcp"]);
  assert.equal(scheduler.tasks[0].delayMs, 30_000);

  await scheduler.runNext();
  assert.equal(calls, 5);
  assert.deepEqual(changes, [
    "http://127.0.0.1:1001/mcp",
    "http://127.0.0.1:2002/mcp",
  ]);
  assert.equal(discovery.url, "http://127.0.0.1:2002/mcp");
  assert.equal(scheduler.tasks[0].delayMs, 30_000);

  await scheduler.runNext();
  assert.equal(calls, 6);
  assert.deepEqual(changes, [
    "http://127.0.0.1:1001/mcp",
    "http://127.0.0.1:2002/mcp",
    null,
  ]);
  assert.equal(discovery.url, null);
  assert.equal(scheduler.tasks[0].delayMs, 5_000);
});

test("resolver failures are treated as unavailable and retried", async () => {
  const scheduler = new FakeScheduler();
  const changes: Array<string | null> = [];
  let calls = 0;
  const discovery = new ServiceDiscovery({
    resolve: async () => {
      calls += 1;
      if (calls === 1) throw new Error("socket failure");
      return "http://127.0.0.1:3003/mcp";
    },
    onChange: (url) => {
      changes.push(url);
    },
    retryDelayMs: 25,
    refreshIntervalMs: 250,
    scheduler,
  });

  discovery.start();
  await flushAsync();
  assert.equal(calls, 1);
  assert.deepEqual(changes, []);
  assert.equal(scheduler.tasks[0].delayMs, 25);

  await scheduler.runNext();
  assert.equal(calls, 2);
  assert.deepEqual(changes, ["http://127.0.0.1:3003/mcp"]);
  assert.equal(scheduler.tasks[0].delayMs, 250);
});

test("stop clears the pending timer and aborts an in-flight resolution", async () => {
  const scheduler = new FakeScheduler();
  const changes: Array<string | null> = [];
  let capturedSignal: AbortSignal | undefined;
  let resolveInFlight: ((url: string | null) => void) | undefined;
  const discovery = new ServiceDiscovery({
    resolve: (signal) => {
      capturedSignal = signal;
      return new Promise((resolve) => {
        resolveInFlight = resolve;
      });
    },
    onChange: (url) => {
      changes.push(url);
    },
    retryDelayMs: 10,
    refreshIntervalMs: 20,
    scheduler,
  });

  discovery.start();
  await flushAsync();
  assert.ok(capturedSignal);
  assert.equal(capturedSignal?.aborted, false);

  discovery.stop();
  assert.equal(capturedSignal?.aborted, true);
  resolveInFlight?.("http://127.0.0.1:4444/mcp");
  await flushAsync();

  assert.deepEqual(changes, []);
  assert.equal(discovery.url, null);
  assert.equal(scheduler.tasks.length, 0);
});

test("stop removes a scheduled refresh timer", async () => {
  const scheduler = new FakeScheduler();
  const discovery = new ServiceDiscovery({
    resolve: async () => "http://127.0.0.1:5555/mcp",
    onChange: () => {},
    retryDelayMs: 10,
    refreshIntervalMs: 20,
    scheduler,
  });

  discovery.start();
  await flushAsync();
  assert.equal(scheduler.tasks.length, 1);

  discovery.stop();
  assert.equal(scheduler.tasks.length, 0);
  await flushAsync();
  assert.equal(discovery.url, "http://127.0.0.1:5555/mcp");
});
