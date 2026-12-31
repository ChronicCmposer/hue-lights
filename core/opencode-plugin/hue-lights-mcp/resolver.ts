import { createSocket } from "node:dgram";

export const SERVICE_TYPE = "_hue-lights-mcp._tcp.local.";
export const INSTANCE_NAME = "Hue Lights MCP";
export const INSTANCE_FULL_NAME = `${INSTANCE_NAME}.${SERVICE_TYPE}`;
export const EXPECTED_PATH = "/mcp";
export const EXPECTED_VERSION = "1";
export const MDNS_ADDRESS = "224.0.0.251";
export const MDNS_PORT = 5353;
export const MDNS_MULTICAST_INTERFACE = "127.0.0.1";
export const DEFAULT_QUERY_TIMEOUT_MS = 750;
export const DEFAULT_QUERY_ATTEMPTS = 2;
export const DEFAULT_RETRY_DELAY_MS = 100;

export const DNS_TYPE_A = 1;
export const DNS_TYPE_PTR = 12;
export const DNS_TYPE_TXT = 16;
export const DNS_TYPE_SRV = 33;

const DNS_CLASS_IN = 1;
const MAX_POINTER_JUMPS = 32;
const MAX_NAME_BYTES = 255;
const MAX_RECORDS = 256;
const MAX_QUESTIONS = 64;

export interface DnsQuestion {
  name: string;
  type: number;
}

export interface SrvData {
  priority: number;
  weight: number;
  port: number;
  target: string;
}

export interface DnsRecord {
  name: string;
  type: number;
  ttl: number;
  ptr?: string;
  txt?: string[];
  srv?: SrvData;
  a?: string;
}

export interface DnsMessage {
  questions: DnsQuestion[];
  records: DnsRecord[];
}

export interface UdpSocket {
  on(event: string, listener: (...args: any[]) => void): unknown;
  off?(event: string, listener: (...args: any[]) => void): unknown;
  removeListener?(event: string, listener: (...args: any[]) => void): unknown;
  bind(port: number, address: string, callback: () => void): void;
  setMulticastInterface?(interfaceAddress: string): void;
  send(
    msg: Uint8Array,
    offset: number,
    length: number,
    port: number,
    address: string,
    callback?: (error: Error | null) => void,
  ): void;
  close(callback?: () => void): void;
}

export interface ResolverOptions {
  createSocket?: () => UdpSocket;
  timeoutMs?: number;
  attempts?: number;
  retryDelayMs?: number;
  signal?: AbortSignal;
}

interface QueryOptions {
  timeoutMs: number;
  attempts: number;
  retryDelayMs: number;
}

function normalizeName(name: string): string {
  return name.endsWith(".") ? name.slice(0, -1).toLowerCase() : name.toLowerCase();
}

function boundedInteger(
  value: number | undefined,
  fallback: number,
  minimum: number,
  maximum: number,
): number {
  if (value === undefined) return fallback;
  if (!Number.isFinite(value)) return fallback;
  const floored = Math.floor(value);
  if (floored < minimum) return minimum;
  if (floored > maximum) return maximum;
  return floored;
}

function encodeName(name: string): number[] {
  const trimmed = name.endsWith(".") ? name.slice(0, -1) : name;
  if (trimmed.length === 0) return [0];
  const encoded: number[] = [];
  for (const label of trimmed.split(".")) {
    if (label.length === 0 || label.length > 63) {
      throw new Error("invalid DNS label length");
    }
    const bytes: number[] = [];
    for (let index = 0; index < label.length; index += 1) {
      const code = label.charCodeAt(index);
      if (code > 0x7f) throw new Error("invalid DNS label character");
      bytes.push(code);
    }
    encoded.push(bytes.length, ...bytes);
  }
  encoded.push(0);
  if (encoded.length > MAX_NAME_BYTES) throw new Error("DNS name too long");
  return encoded;
}

export function encodeQuery(questions: DnsQuestion[]): Uint8Array {
  if (questions.length === 0 || questions.length > MAX_QUESTIONS) {
    throw new Error("invalid DNS question count");
  }
  const bytes = [
    0, 0, 0, 0, 0, questions.length, 0, 0, 0, 0, 0, 0,
  ];
  for (const question of questions) {
    bytes.push(...encodeName(question.name));
    bytes.push(
      (question.type >> 8) & 0xff,
      question.type & 0xff,
      0,
      DNS_CLASS_IN,
    );
  }
  return Uint8Array.from(bytes);
}

function readUint16(buffer: Uint8Array, offset: number): number {
  if (offset + 2 > buffer.length) throw new Error("DNS packet truncated");
  return (buffer[offset] << 8) | buffer[offset + 1];
}

function readUint32(buffer: Uint8Array, offset: number): number {
  if (offset + 4 > buffer.length) throw new Error("DNS packet truncated");
  return (
    ((buffer[offset] << 24) >>> 0) +
    (buffer[offset + 1] << 16) +
    (buffer[offset + 2] << 8) +
    buffer[offset + 3]
  );
}

function decodeName(
  buffer: Uint8Array,
  start: number,
): { name: string; offset: number } {
  const labels: string[] = [];
  let position = start;
  let nextOffset = start;
  let jumped = false;
  let jumps = 0;
  let nameBytes = 0;
  for (;;) {
    if (position >= buffer.length) throw new Error("DNS name truncated");
    const length = buffer[position];
    if (length === 0) {
      if (!jumped) nextOffset = position + 1;
      break;
    }
    if ((length & 0xc0) === 0xc0) {
      if (position + 1 >= buffer.length) throw new Error("DNS pointer truncated");
      const pointer = ((length & 0x3f) << 8) | buffer[position + 1];
      if (pointer >= buffer.length) throw new Error("DNS pointer out of range");
      if (!jumped) {
        nextOffset = position + 2;
        jumped = true;
      }
      position = pointer;
      jumps += 1;
      if (jumps > MAX_POINTER_JUMPS) throw new Error("DNS pointer loop");
      continue;
    }
    if ((length & 0xc0) !== 0) throw new Error("invalid DNS label prefix");
    if (length > 63 || position + 1 + length > buffer.length) {
      throw new Error("DNS label truncated");
    }
    let label = "";
    for (let index = 0; index < length; index += 1) {
      label += String.fromCharCode(buffer[position + 1 + index]);
    }
    labels.push(label);
    nameBytes += length + 1;
    if (nameBytes > MAX_NAME_BYTES) throw new Error("DNS name too long");
    position += length + 1;
    if (!jumped) nextOffset = position;
  }
  return { name: labels.join("."), offset: nextOffset };
}

function parseTxtRdata(
  buffer: Uint8Array,
  start: number,
  end: number,
): string[] {
  const entries: string[] = [];
  let position = start;
  while (position < end) {
    const length = buffer[position];
    position += 1;
    if (position + length > end) throw new Error("TXT record truncated");
    let entry = "";
    for (let index = 0; index < length; index += 1) {
      entry += String.fromCharCode(buffer[position + index]);
    }
    entries.push(entry);
    position += length;
  }
  return entries;
}

export function parseDnsMessage(message: Uint8Array): DnsMessage {
  if (message.length < 12) throw new Error("DNS header truncated");
  const questionCount = readUint16(message, 4);
  const answerCount = readUint16(message, 6);
  const authorityCount = readUint16(message, 8);
  const additionalCount = readUint16(message, 10);
  if (questionCount > MAX_QUESTIONS) throw new Error("too many DNS questions");
  const recordCount = answerCount + authorityCount + additionalCount;
  if (recordCount > MAX_RECORDS) throw new Error("too many DNS records");

  let offset = 12;
  const questions: DnsQuestion[] = [];
  for (let index = 0; index < questionCount; index += 1) {
    const decoded = decodeName(message, offset);
    offset = decoded.offset;
    if (offset + 4 > message.length) throw new Error("DNS question truncated");
    const type = readUint16(message, offset);
    const qclass = readUint16(message, offset + 2);
    if (qclass !== DNS_CLASS_IN) throw new Error("unsupported DNS question class");
    questions.push({ name: decoded.name, type });
    offset += 4;
  }

  const records: DnsRecord[] = [];
  for (let index = 0; index < recordCount; index += 1) {
    const decoded = decodeName(message, offset);
    offset = decoded.offset;
    if (offset + 10 > message.length) throw new Error("DNS record truncated");
    const type = readUint16(message, offset);
    const rclass = readUint16(message, offset + 2);
    const ttl = readUint32(message, offset + 4);
    const rdataLength = readUint16(message, offset + 8);
    if (rclass !== DNS_CLASS_IN) throw new Error("unsupported DNS record class");
    const rdataStart = offset + 10;
    const rdataEnd = rdataStart + rdataLength;
    if (rdataEnd > message.length) throw new Error("DNS rdata truncated");
    const record: DnsRecord = { name: decoded.name, type, ttl };
    if (type === DNS_TYPE_PTR) {
      const target = decodeName(message, rdataStart);
      if (target.offset > rdataEnd) throw new Error("PTR target exceeds rdata");
      record.ptr = target.name;
    } else if (type === DNS_TYPE_SRV) {
      if (rdataLength < 7) throw new Error("SRV record truncated");
      const target = decodeName(message, rdataStart + 6);
      if (target.offset > rdataEnd) throw new Error("SRV target exceeds rdata");
      record.srv = {
        priority: readUint16(message, rdataStart),
        weight: readUint16(message, rdataStart + 2),
        port: readUint16(message, rdataStart + 4),
        target: target.name,
      };
    } else if (type === DNS_TYPE_TXT) {
      record.txt = parseTxtRdata(message, rdataStart, rdataEnd);
    } else if (type === DNS_TYPE_A) {
      if (rdataLength !== 4) throw new Error("invalid A record length");
      record.a = `${message[rdataStart]}.${message[rdataStart + 1]}.${message[rdataStart + 2]}.${message[rdataStart + 3]}`;
    }
    records.push(record);
    offset = rdataEnd;
  }
  return { questions, records };
}

export function validateTxtEntries(
  entries: string[],
): { path: string; version: string } {
  if (entries.length === 0) throw new Error("missing TXT records");
  const values = new Map<string, string>();
  for (const entry of entries) {
    for (let index = 0; index < entry.length; index += 1) {
      const code = entry.charCodeAt(index);
      if (code < 0x20 || code === 0x7f) throw new Error("malformed TXT record");
    }
    const separator = entry.indexOf("=");
    if (separator <= 0) throw new Error("malformed TXT record");
    const key = entry.slice(0, separator);
    const value = entry.slice(separator + 1);
    const existing = values.get(key);
    if (existing !== undefined && existing !== value) {
      throw new Error("conflicting TXT record");
    }
    values.set(key, value);
  }
  const path = values.get("path");
  const version = values.get("v");
  if (path !== EXPECTED_PATH) throw new Error("unexpected TXT path");
  if (version !== EXPECTED_VERSION) throw new Error("unexpected TXT version");
  return { path, version };
}

export function buildLoopbackMcpUrl(port: number): string {
  if (!Number.isInteger(port) || port <= 0 || port > 65535) {
    throw new Error("invalid SRV port");
  }
  return `http://127.0.0.1:${port}${EXPECTED_PATH}`;
}

function hasMatchingPtr(records: DnsRecord[]): boolean {
  return records.some(
    (record) =>
      record.type === DNS_TYPE_PTR &&
      normalizeName(record.name) === normalizeName(SERVICE_TYPE) &&
      record.ptr !== undefined &&
      normalizeName(record.ptr) === normalizeName(INSTANCE_FULL_NAME),
  );
}

function hasSrvForInstance(records: DnsRecord[]): boolean {
  return records.some(
    (record) =>
      record.type === DNS_TYPE_SRV &&
      normalizeName(record.name) === normalizeName(INSTANCE_FULL_NAME) &&
      record.srv !== undefined,
  );
}

function hasTxtForInstance(records: DnsRecord[]): boolean {
  return records.some(
    (record) =>
      record.type === DNS_TYPE_TXT &&
      normalizeName(record.name) === normalizeName(INSTANCE_FULL_NAME) &&
      record.txt !== undefined,
  );
}

function hasAddressForTarget(records: DnsRecord[], target: string): boolean {
  return records.some(
    (record) =>
      record.type === DNS_TYPE_A &&
      normalizeName(record.name) === normalizeName(target) &&
      record.a !== undefined,
  );
}

function selectSrv(records: DnsRecord[]): SrvData | undefined {
  const record = records.find(
    (candidate) =>
      candidate.type === DNS_TYPE_SRV &&
      normalizeName(candidate.name) === normalizeName(INSTANCE_FULL_NAME) &&
      candidate.srv !== undefined,
  );
  return record?.srv;
}

function selectTxt(records: DnsRecord[]): string[] | undefined {
  const record = records.find(
    (candidate) =>
      candidate.type === DNS_TYPE_TXT &&
      normalizeName(candidate.name) === normalizeName(INSTANCE_FULL_NAME) &&
      candidate.txt !== undefined,
  );
  return record?.txt;
}

function defaultCreateSocket(): UdpSocket {
  return createSocket({ type: "udp4", reuseAddr: true }) as unknown as UdpSocket;
}

function detach(socket: UdpSocket, event: string, listener: (...args: any[]) => void): void {
  if (socket.off) {
    socket.off(event, listener);
    return;
  }
  socket.removeListener?.(event, listener);
}

function abortableDelay(ms: number, signal: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal.removeEventListener("abort", finish);
      resolve();
    };
    const timer = setTimeout(finish, ms);
    signal.addEventListener("abort", finish, { once: true });
  });
}

function bindSocket(
  socket: UdpSocket,
  timeoutMs: number,
  signal: AbortSignal,
): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false);
  return new Promise((resolve) => {
    let settled = false;
    const finish = (ok: boolean) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal.removeEventListener("abort", onAbort);
      detach(socket, "error", onError);
      resolve(ok);
    };
    const onAbort = () => finish(false);
    const onError = () => finish(false);
    const timer = setTimeout(() => finish(false), timeoutMs);
    signal.addEventListener("abort", onAbort, { once: true });
    socket.on("error", onError);
    try {
      socket.bind(0, "0.0.0.0", () => finish(true));
    } catch {
      finish(false);
    }
  });
}

function queryRecords(
  socket: UdpSocket,
  questions: DnsQuestion[],
  isComplete: (records: DnsRecord[]) => boolean,
  options: QueryOptions,
  signal: AbortSignal,
): Promise<DnsRecord[]> {
  const collected: DnsRecord[] = [];
  const packet = encodeQuery(questions);
  const attempt = async (index: number): Promise<DnsRecord[]> => {
    if (signal.aborted || isComplete(collected)) return collected;
    await new Promise<void>((resolve) => {
      let settled = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const finish = () => {
        if (settled) return;
        settled = true;
        if (timer !== undefined) clearTimeout(timer);
        detach(socket, "message", onMessage);
        detach(socket, "error", onError);
        signal.removeEventListener("abort", onAbort);
        resolve();
      };
      const onMessage = (message: Uint8Array) => {
        if (settled) return;
        try {
          const parsed = parseDnsMessage(message);
          collected.push(...parsed.records);
          if (isComplete(collected)) finish();
        } catch {
          return;
        }
      };
      const onError = () => finish();
      const onAbort = () => finish();
      socket.on("message", onMessage);
      socket.on("error", onError);
      signal.addEventListener("abort", onAbort, { once: true });
      timer = setTimeout(finish, options.timeoutMs);
      if (signal.aborted) {
        finish();
        return;
      }
      try {
        socket.send(
          packet,
          0,
          packet.length,
          MDNS_PORT,
          MDNS_ADDRESS,
          (error) => {
            if (error) finish();
          },
        );
      } catch {
        finish();
      }
    });
    if (isComplete(collected)) return collected;
    if (index + 1 < options.attempts) {
      await abortableDelay(options.retryDelayMs, signal);
      return attempt(index + 1);
    }
    return collected;
  };
  return attempt(0);
}

export async function resolveHueLightsMcp(
  options: ResolverOptions = {},
): Promise<string | null> {
  const queryOptions: QueryOptions = {
    timeoutMs: boundedInteger(
      options.timeoutMs,
      DEFAULT_QUERY_TIMEOUT_MS,
      1,
      10_000,
    ),
    attempts: boundedInteger(
      options.attempts,
      DEFAULT_QUERY_ATTEMPTS,
      1,
      10,
    ),
    retryDelayMs: boundedInteger(
      options.retryDelayMs,
      DEFAULT_RETRY_DELAY_MS,
      0,
      10_000,
    ),
  };
  const signal = options.signal ?? new AbortController().signal;
  if (signal.aborted) return null;
  const socket = (options.createSocket ?? defaultCreateSocket)();
  const onUncaughtError = () => {};
  socket.on("error", onUncaughtError);
  try {
    const bound = await bindSocket(socket, queryOptions.timeoutMs, signal);
    if (!bound) return null;
    if (typeof socket.setMulticastInterface === "function") {
      socket.setMulticastInterface(MDNS_MULTICAST_INTERFACE);
    }
    const ptrRecords = await queryRecords(
      socket,
      [{ name: SERVICE_TYPE, type: DNS_TYPE_PTR }],
      hasMatchingPtr,
      queryOptions,
      signal,
    );
    if (signal.aborted || !hasMatchingPtr(ptrRecords)) return null;
    const serviceRecords = await queryRecords(
      socket,
      [
        { name: INSTANCE_FULL_NAME, type: DNS_TYPE_SRV },
        { name: INSTANCE_FULL_NAME, type: DNS_TYPE_TXT },
      ],
      (records) => hasSrvForInstance(records) && hasTxtForInstance(records),
      queryOptions,
      signal,
    );
    if (signal.aborted) return null;
    const srv = selectSrv(serviceRecords);
    const txt = selectTxt(serviceRecords);
    if (!srv || !txt) return null;
    validateTxtEntries(txt);
    if (!srv.target) return null;
    const url = buildLoopbackMcpUrl(srv.port);
    await queryRecords(
      socket,
      [{ name: srv.target, type: DNS_TYPE_A }],
      (records) => hasAddressForTarget(records, srv.target),
      queryOptions,
      signal,
    );
    if (signal.aborted) return null;
    return url;
  } catch {
    return null;
  } finally {
    detach(socket, "error", onUncaughtError);
    try {
      socket.close();
    } catch {
    }
  }
}
