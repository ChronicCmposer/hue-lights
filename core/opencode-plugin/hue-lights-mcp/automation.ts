export const HUE_SERVER_NAME = "hue-lights";
export const SCHEDULED_JOB_EVENT = "hue.scheduled_job.finished";
export const AUTOMATION_NAME_PREFIX = "hue-lights scheduled jobs ";
export const AUTOMATION_TOOL_NAME = "automation_create";
export const AUTOMATION_PROMPT =
  "A scheduled Hue job finished. Use the event JSON below to report the result and take any follow-up action the user asked for.";

export interface AutomationTriggerRequest {
  type: "event";
  server: string;
  event: string;
  args: { session_id: string };
}

export interface AutomationPromptActionRequest {
  type: "prompt";
  prompt: string;
}

export interface AutomationCreateRequest {
  name: string;
  trigger: AutomationTriggerRequest;
  action: AutomationPromptActionRequest;
}

export interface AutomationListInput {
  sessionID?: string;
  directory?: string;
}

export interface AutomationDeleteInput {
  automationID: string;
}

export interface AutomationService {
  list(input?: AutomationListInput): Promise<unknown>;
  delete(input: AutomationDeleteInput): Promise<unknown>;
}

export function automationName(sessionID: string): string {
  return `${AUTOMATION_NAME_PREFIX}${sessionID}`;
}

export function automationCreateRequest(
  sessionID: string,
): AutomationCreateRequest {
  return {
    name: automationName(sessionID),
    trigger: {
      type: "event",
      server: HUE_SERVER_NAME,
      event: SCHEDULED_JOB_EVENT,
      args: { session_id: sessionID },
    },
    action: { type: "prompt", prompt: AUTOMATION_PROMPT },
  };
}

export function automationInstruction(sessionID: string): string {
  const request = JSON.stringify(automationCreateRequest(sessionID));
  return [
    "Hue Lights scheduled jobs: create the Hue event watch for this session once with the",
    `\`${AUTOMATION_TOOL_NAME}\` tool (Code Mode: \`tools.automation.create\`) using this exact request:`,
    request,
    "OpenCode may ask for approval. Do not create another Hue event watch for this session once it exists.",
  ].join(" ");
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function matchesHueTrigger(
  entry: Record<string, unknown>,
  sessionID: string,
): boolean {
  const trigger = entry.trigger;
  if (!isRecord(trigger)) return false;
  if (
    trigger.type !== "event" ||
    trigger.server !== HUE_SERVER_NAME ||
    trigger.event !== SCHEDULED_JOB_EVENT
  ) {
    return false;
  }
  const args = trigger.args;
  if (!isRecord(args)) return false;
  return args.session_id === sessionID;
}

function belongsToSession(
  entry: Record<string, unknown>,
  sessionID: string,
): boolean {
  if (entry.sessionID === undefined) return true;
  return entry.sessionID === sessionID;
}

export function isMatchingHueAutomation(
  entry: unknown,
  sessionID: string,
): boolean {
  if (!isRecord(entry)) return false;
  if (!matchesHueTrigger(entry, sessionID)) return false;
  return belongsToSession(entry, sessionID);
}

export function isNamedHueAutomation(
  entry: unknown,
  sessionID: string,
): boolean {
  if (!isRecord(entry)) return false;
  if (entry.name !== automationName(sessionID)) return false;
  if (!matchesHueTrigger(entry, sessionID)) return false;
  return belongsToSession(entry, sessionID);
}

function automationIDOf(entry: unknown): string | undefined {
  if (!isRecord(entry)) return undefined;
  if (typeof entry.id !== "string" || entry.id.length === 0) return undefined;
  return entry.id;
}

export async function cleanupSessionAutomations(
  service: AutomationService,
  sessionID: string,
  directory: string | undefined,
): Promise<string[]> {
  const query: AutomationListInput =
    directory !== undefined && directory.length > 0
      ? { directory }
      : { sessionID };
  let entries: unknown;
  try {
    entries = await service.list(query);
  } catch {
    return [];
  }
  if (!Array.isArray(entries)) return [];
  const ids = new Set<string>();
  for (const entry of entries) {
    if (!isNamedHueAutomation(entry, sessionID)) continue;
    const id = automationIDOf(entry);
    if (id !== undefined) ids.add(id);
  }
  const removed: string[] = [];
  for (const id of ids) {
    try {
      await service.delete({ automationID: id });
      removed.push(id);
    } catch {
    }
  }
  return removed;
}
