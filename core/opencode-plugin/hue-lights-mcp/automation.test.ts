import assert from "node:assert/strict";
import { test } from "bun:test";

import {
  AUTOMATION_NAME_PREFIX,
  AUTOMATION_PROMPT,
  automationCreateRequest,
  automationInstruction,
  automationName,
  cleanupSessionAutomations,
  isMatchingHueAutomation,
  isNamedHueAutomation,
} from "./automation.ts";
import { createHueLightsMcpPlugin } from "./index.ts";
import {
  FakePluginContext,
  FakeScheduler,
  flushAsync,
} from "./test_support.ts";

const SESSION_ID = "ses_2c9f880ea001Go1SsrTcS2hdeF";
const OTHER_SESSION_ID = "ses_2c9f880ea001OtherSessionId000";

function matchingAutomation(sessionID: string, id: string) {
  return {
    id,
    name: automationName(sessionID),
    sessionID,
    trigger: {
      type: "event",
      server: "hue-lights",
      event: "hue.scheduled_job.finished",
      args: { session_id: sessionID },
    },
    action: { type: "prompt", prompt: AUTOMATION_PROMPT },
  };
}

async function setupPlugin(context: FakePluginContext) {
  const scheduler = new FakeScheduler();
  const plugin = createHueLightsMcpPlugin({
    resolveService: async () => null,
    retryIntervalMs: 100,
    refreshIntervalMs: 300,
    scheduler,
  });
  const cleanup = await plugin.setup(context);
  return { cleanup, scheduler };
}

test("context hook injects the exact session automation instruction once", async () => {
  const context = new FakePluginContext();
  const { cleanup } = await setupPlugin(context);

  assert.equal(context.session.hookName, "context");
  const system: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system });
  await flushAsync();

  assert.deepEqual(context.experimental.automation.listCalls, [
    { sessionID: SESSION_ID },
  ]);
  assert.equal(system.length, 1);
  assert.equal(system[0].type, "text");
  const text = system[0].text;
  assert.ok(text.includes(SESSION_ID));
  assert.ok(text.includes("automation_create"));
  assert.ok(text.includes("tools.automation.create"));
  assert.ok(text.includes(JSON.stringify(automationCreateRequest(SESSION_ID))));
  assert.equal(text, automationInstruction(SESSION_ID));
  await cleanup();
});

test("automation create request uses the agreed name, trigger, prompt, and default target", () => {
  const request = automationCreateRequest(SESSION_ID);
  assert.equal(request.name, `${AUTOMATION_NAME_PREFIX}${SESSION_ID}`);
  assert.equal(request.name, automationName(SESSION_ID));
  assert.deepEqual(request.trigger, {
    type: "event",
    server: "hue-lights",
    event: "hue.scheduled_job.finished",
    args: { session_id: SESSION_ID },
  });
  assert.deepEqual(request.action, {
    type: "prompt",
    prompt: AUTOMATION_PROMPT,
  });
  assert.equal(AUTOMATION_PROMPT, "A scheduled Hue job finished. Use the event JSON below to report the result and take any follow-up action the user asked for.");
  assert.equal("to" in request.action, false);
});

test("context hook skips injection when a matching Hue automation exists", async () => {
  const context = new FakePluginContext();
  context.experimental.automation.entries = [
    matchingAutomation(SESSION_ID, "aut_existing"),
  ];
  const { cleanup } = await setupPlugin(context);

  const system: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system });
  assert.equal(system.length, 0);
  await cleanup();
});

test("context hook injects again on repeated requests until the automation exists", async () => {
  const context = new FakePluginContext();
  const { cleanup } = await setupPlugin(context);

  const first: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system: first });
  const second: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system: second });
  assert.equal(first.length, 1);
  assert.equal(second.length, 1);
  assert.equal(first[0].text, second[0].text);

  context.experimental.automation.entries = [
    matchingAutomation(SESSION_ID, "aut_created"),
  ];
  const third: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system: third });
  assert.equal(third.length, 0);
  await cleanup();
});

test("context hook tolerates listing failures, malformed listings, and invalid events", async () => {
  const context = new FakePluginContext();
  const { cleanup } = await setupPlugin(context);

  context.experimental.automation.listImpl = async () => {
    throw new Error("automation service unavailable");
  };
  const afterError: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system: afterError });
  assert.equal(afterError.length, 0);

  context.experimental.automation.listImpl = async () => ({ malformed: true });
  const afterMalformed: Array<{ type: "text"; text: string }> = [];
  await context.session.context({
    sessionID: SESSION_ID,
    system: afterMalformed,
  });
  assert.equal(afterMalformed.length, 0);

  context.experimental.automation.listImpl = async () => [
    null,
    "bad",
    { name: automationName(SESSION_ID) },
  ];
  const afterJunk: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system: afterJunk });
  assert.equal(afterJunk.length, 1);

  const empty: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: "", system: empty });
  assert.equal(empty.length, 0);
  await cleanup();
});

test("matching helpers require the exact Hue trigger for the session", () => {
  const entry = matchingAutomation(SESSION_ID, "aut_1");
  assert.equal(isMatchingHueAutomation(entry, SESSION_ID), true);
  assert.equal(isNamedHueAutomation(entry, SESSION_ID), true);
  assert.equal(isMatchingHueAutomation(entry, OTHER_SESSION_ID), false);
  assert.equal(isNamedHueAutomation(entry, OTHER_SESSION_ID), false);
  assert.equal(
    isMatchingHueAutomation({ ...entry, name: "unrelated" }, SESSION_ID),
    true,
  );
  assert.equal(
    isNamedHueAutomation({ ...entry, name: "unrelated" }, SESSION_ID),
    false,
  );
  assert.equal(
    isNamedHueAutomation(
      {
        ...entry,
        trigger: { ...entry.trigger, server: "other" },
      },
      SESSION_ID,
    ),
    false,
  );
  assert.equal(isNamedHueAutomation({ ...entry, sessionID: OTHER_SESSION_ID }, SESSION_ID), false);
});

test("session.deleted cleanup removes only matching Hue-named automations for the directory", async () => {
  const context = new FakePluginContext();
  context.location = { directory: "/workspace/project" };
  context.experimental.automation.entries = [
    matchingAutomation(SESSION_ID, "aut_match"),
    matchingAutomation(SESSION_ID, "aut_duplicate"),
    matchingAutomation(OTHER_SESSION_ID, "aut_other_session"),
    {
      id: "aut_unrelated",
      name: "daily reminder",
      sessionID: SESSION_ID,
      trigger: { type: "every", every: "1 hour" },
    },
    {
      id: "aut_wrong_trigger",
      name: automationName(SESSION_ID),
      sessionID: SESSION_ID,
      trigger: { type: "event", server: "hue-lights", event: "other.event" },
    },
    null,
    {},
  ];
  const { cleanup } = await setupPlugin(context);

  await context.event.emit({
    type: "session.deleted",
    data: { sessionID: SESSION_ID },
  });

  assert.equal(
    context.experimental.automation.listCalls.some(
      (call) =>
        JSON.stringify(call) ===
        JSON.stringify({ directory: "/workspace/project" }),
    ),
    true,
  );
  assert.deepEqual(
    context.experimental.automation.deleteCalls.map((call) => call.automationID).sort(),
    ["aut_duplicate", "aut_match"],
  );
  await cleanup();
});

test("session.deleted cleanup prefers the event directory over the plugin location", async () => {
  const context = new FakePluginContext();
  context.location = { directory: "/workspace" };
  context.experimental.automation.entries = [];
  const { cleanup } = await setupPlugin(context);

  await context.event.emit({
    type: "session.deleted",
    data: { sessionID: SESSION_ID },
    location: { directory: "/workspace/other" },
  });

  assert.deepEqual(context.experimental.automation.listCalls.at(-1), {
    directory: "/workspace/other",
  });
  await cleanup();
});

test("session.deleted cleanup continues after delete and list failures", async () => {
  const context = new FakePluginContext();
  context.experimental.automation.entries = [
    matchingAutomation(SESSION_ID, "aut_first"),
    matchingAutomation(SESSION_ID, "aut_second"),
  ];
  context.experimental.automation.deleteErrors.set(
    "aut_first",
    new Error("permission denied"),
  );
  const { cleanup } = await setupPlugin(context);

  await context.event.emit({
    type: "session.deleted",
    data: { sessionID: SESSION_ID },
  });
  assert.equal(context.experimental.automation.deleteCalls.length, 2);

  context.experimental.automation.listImpl = async () => {
    throw new Error("automation service unavailable");
  };
  const removed = await cleanupSessionAutomations(
    context.experimental.automation,
    SESSION_ID,
    "/workspace",
  );
  assert.deepEqual(removed, []);
  await cleanup();
});

test("plugin disposal removes the context hook, event subscription, and timers", async () => {
  const context = new FakePluginContext();
  const { cleanup, scheduler } = await setupPlugin(context);
  const stream = context.event.streams[0];
  assert.ok(stream);
  assert.deepEqual(stream.options?.types, ["session.deleted"]);

  const before = context.experimental.automation.listCalls.length;
  await cleanup();
  await flushAsync();

  assert.equal(context.session.disposeCalls, 1);
  assert.equal(stream.options?.signal?.aborted, true);
  assert.equal(stream.returnCalls >= 1, true);
  assert.equal(context.mcp.disposeCalls, 1);
  assert.equal(scheduler.tasks.length, 0);

  const system: Array<{ type: "text"; text: string }> = [];
  await context.session.context({ sessionID: SESSION_ID, system });
  assert.equal(system.length, 0);
  assert.equal(context.experimental.automation.listCalls.length, before);
  await cleanup();
  assert.equal(context.session.disposeCalls, 1);
});
