import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { test } from "bun:test";

import {
  HUE_SERVER_NAME,
  SCHEDULED_JOB_EVENT,
  automationCreateRequest,
} from "./automation.ts";
import { MCP_PROTOCOL, SERVER_NAME } from "./index.ts";
import {
  EXPECTED_PATH,
  EXPECTED_TXT,
  EXPECTED_VERSION,
  INSTANCE_NAME,
  SERVICE_TYPE,
} from "./discovery.ts";

const SESSION_ID = "ses_e2e_contract_session";

interface EventsFixture {
  capability_key: string;
  capability_value: { events: { types: string[] } };
  event_type: {
    name: string;
    delivery: string[];
    inputSchema: {
      properties: { session_id: { type: string; minLength: number; maxLength: number } };
      required: string[];
      additionalProperties: boolean;
    };
    payloadSchema: {
      properties: Record<string, unknown>;
      required: string[];
      additionalProperties: boolean;
    };
  };
  messages: {
    event: {
      method: string;
      params: { data: Record<string, unknown> };
    };
  };
}

function fixturePath(): string {
  const raw = process.env.HUE_MCP_EVENTS_FIXTURE;
  assert.ok(raw, "HUE_MCP_EVENTS_FIXTURE must point at the committed server event fixture");
  const roots: string[] = [];
  const srcDir = process.env.TEST_SRCDIR;
  if (srcDir) {
    const workspace = process.env.TEST_WORKSPACE;
    if (workspace) roots.push(join(srcDir, workspace));
    roots.push(srcDir);
  }
  roots.push(process.cwd());
  for (const root of roots) {
    const candidate = resolve(root, raw);
    if (existsSync(candidate)) return candidate;
  }
  throw new Error(`cannot resolve event fixture ${raw}`);
}

function loadFixture(): EventsFixture {
  return JSON.parse(readFileSync(fixturePath(), "utf8")) as EventsFixture;
}

test("server event fixture matches the plugin automation contract", () => {
  const fixture = loadFixture();
  assert.equal(fixture.capability_key, "io.modelcontextprotocol/events");
  assert.deepEqual(fixture.capability_value, {
    events: { types: ["hue.scheduled_job.finished"] },
  });
  assert.equal(fixture.event_type.name, SCHEDULED_JOB_EVENT);
  assert.equal(fixture.event_type.name, "hue.scheduled_job.finished");
  assert.deepEqual(fixture.event_type.delivery, ["push"]);
  assert.equal(fixture.event_type.inputSchema.additionalProperties, false);
  assert.deepEqual(fixture.event_type.inputSchema.required, ["session_id"]);
  assert.equal(
    fixture.event_type.inputSchema.properties.session_id.type,
    "string",
  );
  const sessionSchema = fixture.event_type.inputSchema.properties.session_id;
  assert.ok(sessionSchema.maxLength > 0);
  const request = automationCreateRequest(SESSION_ID);
  const trigger = request.trigger;
  assert.equal(trigger.server, HUE_SERVER_NAME);
  assert.equal(trigger.server, SERVER_NAME);
  assert.equal(trigger.event, fixture.event_type.name);
  assert.deepEqual(
    Object.keys(trigger.args),
    fixture.event_type.inputSchema.required,
  );
  assert.deepEqual(trigger.args, { session_id: SESSION_ID });
});

test("server event fixture payload fields match the plugin expectations", () => {
  const fixture = loadFixture();
  const payloadSchema = fixture.event_type.payloadSchema;
  assert.equal(payloadSchema.additionalProperties, false);
  for (const field of [
    "session_id",
    "description",
    "id",
    "source",
    "kind",
    "text",
    "metadata",
  ]) {
    assert.ok(
      Object.hasOwn(payloadSchema.properties, field),
      `missing payload field ${field}`,
    );
  }
  assert.deepEqual(
    [...payloadSchema.required].sort(),
    [
      "description",
      "id",
      "kind",
      "metadata",
      "session_id",
      "source",
      "text",
    ],
  );
  assert.deepEqual(
    Object.keys(fixture.messages.event.params.data).sort(),
    [...payloadSchema.required].sort(),
  );
  assert.equal(fixture.messages.event.method, "notifications/events/event");
});

test("plugin discovery identity and protocol match the server contract", () => {
  const fixture = loadFixture();
  assert.equal(SERVICE_TYPE, "_hue-lights-mcp._tcp.local.");
  assert.equal(INSTANCE_NAME, "Hue Lights MCP");
  assert.equal(EXPECTED_PATH, "/mcp");
  assert.equal(EXPECTED_VERSION, "1");
  assert.deepEqual(EXPECTED_TXT, { path: "/mcp", v: "1" });
  assert.equal(SERVER_NAME, "hue-lights");
  assert.equal(MCP_PROTOCOL, "2026-07-28");
  assert.equal(fixture.event_type.name, SCHEDULED_JOB_EVENT);
});
