import assert from "node:assert/strict";
import { test } from "bun:test";

import {
  DNS_TYPE_A,
  DNS_TYPE_PTR,
  DNS_TYPE_SRV,
  DNS_TYPE_TXT,
  INSTANCE_FULL_NAME,
  MDNS_ADDRESS,
  MDNS_MULTICAST_INTERFACE,
  MDNS_PORT,
  SERVICE_TYPE,
  buildLoopbackMcpUrl,
  parseDnsMessage,
  resolveHueLightsMcp,
  validateTxtEntries,
  type DnsQuestion,
  type UdpSocket,
} from "./resolver.ts";

interface ResponseRecord {
  name: string;
  type: number;
  ptr?: string;
  srv?: { priority?: number; weight?: number; port: number; target: string };
  txt?: string[];
  a?: string;
}

function encodeTestName(name: string): number[] {
  const trimmed = name.endsWith(".") ? name.slice(0, -1) : name;
  const bytes: number[] = [];
  for (const label of trimmed.split(".")) {
    bytes.push(label.length);
    for (let index = 0; index < label.length; index += 1) {
      bytes.push(label.charCodeAt(index));
    }
  }
  bytes.push(0);
  return bytes;
}

function encodeTxt(entries: string[]): number[] {
  const bytes: number[] = [];
  for (const entry of entries) {
    bytes.push(entry.length);
    for (let index = 0; index < entry.length; index += 1) {
      bytes.push(entry.charCodeAt(index));
    }
  }
  return bytes;
}

function encodeResponse(records: ResponseRecord[]): Uint8Array {
  const bytes = [0, 0, 0x84, 0, 0, 0, records.length >> 8, records.length & 0xff, 0, 0, 0, 0];
  for (const record of records) {
    bytes.push(...encodeTestName(record.name));
    bytes.push(record.type >> 8, record.type & 0xff, 0, 1, 0, 0, 0, 120);
    let rdata: number[] = [];
    if (record.type === DNS_TYPE_PTR) {
      rdata = encodeTestName(record.ptr ?? "");
    } else if (record.type === DNS_TYPE_SRV && record.srv) {
      const port = record.srv.port;
      const priority = record.srv.priority ?? 0;
      const weight = record.srv.weight ?? 0;
      rdata = [
        priority >> 8,
        priority & 0xff,
        weight >> 8,
        weight & 0xff,
        port >> 8,
        port & 0xff,
        ...encodeTestName(record.srv.target),
      ];
    } else if (record.type === DNS_TYPE_TXT) {
      rdata = encodeTxt(record.txt ?? []);
    } else if (record.type === DNS_TYPE_A) {
      rdata = (record.a ?? "127.0.0.1").split(".").map((part) => Number(part));
    }
    bytes.push(rdata.length >> 8, rdata.length & 0xff, ...rdata);
  }
  return Uint8Array.from(bytes);
}

type Responder = (
  questions: DnsQuestion[],
) => Uint8Array | Uint8Array[] | undefined;

class FakeSocket implements UdpSocket {
  sent: Array<{
    questions: DnsQuestion[];
    port: number;
    address: string;
  }> = [];
  closed = 0;
  responder: Responder | undefined;
  multicastInterfaces: string[] = [];
  interfaceSetBeforeSend: boolean[] = [];
  setMulticastInterface: ((address: string) => void) | undefined;
  private listeners = new Map<string, Set<(...args: any[]) => void>>();

  constructor(withMulticastInterface = true) {
    if (withMulticastInterface) {
      this.setMulticastInterface = (address: string) => {
        this.multicastInterfaces.push(address);
      };
    }
  }

  on(event: string, listener: (...args: any[]) => void): this {
    const set = this.listeners.get(event) ?? new Set();
    set.add(listener);
    this.listeners.set(event, set);
    return this;
  }

  off(event: string, listener: (...args: any[]) => void): this {
    this.listeners.get(event)?.delete(listener);
    return this;
  }

  removeListener(event: string, listener: (...args: any[]) => void): this {
    return this.off(event, listener);
  }

  bind(_port: number, _address: string, callback: () => void): void {
    callback();
  }

  send(
    msg: Uint8Array,
    offset: number,
    length: number,
    port: number,
    address: string,
    callback?: (error: Error | null) => void,
  ): void {
    const packet = msg.slice(offset, offset + length);
    const parsed = parseDnsMessage(packet);
    this.interfaceSetBeforeSend.push(this.multicastInterfaces.length > 0);
    this.sent.push({ questions: parsed.questions, port, address });
    const response = this.responder?.(parsed.questions);
    if (Array.isArray(response)) {
      for (const item of response) this.emitMessage(item);
    } else if (response) {
      this.emitMessage(response);
    }
    callback?.(null);
  }

  close(callback?: () => void): void {
    this.closed += 1;
    callback?.();
  }

  emitMessage(message: Uint8Array): void {
    for (const listener of [...(this.listeners.get("message") ?? [])]) {
      listener(message);
    }
  }
}

function ptrRecord(target = INSTANCE_FULL_NAME): ResponseRecord {
  return { name: SERVICE_TYPE, type: DNS_TYPE_PTR, ptr: target };
}

function srvRecord(
  port = 41234,
  target = "hue-host.local",
): ResponseRecord {
  return {
    name: INSTANCE_FULL_NAME,
    type: DNS_TYPE_SRV,
    srv: { port, target },
  };
}

function txtRecord(entries = ["path=/mcp", "v=1"]): ResponseRecord {
  return { name: INSTANCE_FULL_NAME, type: DNS_TYPE_TXT, txt: entries };
}

function aRecord(address = "192.168.1.42"): ResponseRecord {
  return { name: "hue-host.local", type: DNS_TYPE_A, a: address };
}

function standardResponder(options?: {
  ptr?: ResponseRecord | null;
  srv?: ResponseRecord | null;
  txt?: ResponseRecord | null;
  a?: ResponseRecord | null;
}): Responder {
  return (questions) => {
    const types = questions.map((question) => question.type);
    if (types.includes(DNS_TYPE_PTR)) {
      const ptr = options?.ptr === undefined ? ptrRecord() : options.ptr;
      return ptr ? encodeResponse([ptr]) : undefined;
    }
    if (types.includes(DNS_TYPE_SRV) || types.includes(DNS_TYPE_TXT)) {
      const records: ResponseRecord[] = [];
      const srv = options?.srv === undefined ? srvRecord() : options.srv;
      const txt = options?.txt === undefined ? txtRecord() : options.txt;
      if (srv) records.push(srv);
      if (txt) records.push(txt);
      return records.length > 0 ? encodeResponse(records) : undefined;
    }
    if (types.includes(DNS_TYPE_A)) {
      const a = options?.a === undefined ? aRecord() : options.a;
      return a ? encodeResponse([a]) : undefined;
    }
    return undefined;
  };
}

async function resolveWith(
  socket: FakeSocket,
  timeoutMs = 20,
  attempts = 1,
  signal?: AbortSignal,
): Promise<string | null> {
  return resolveHueLightsMcp({
    createSocket: () => socket,
    timeoutMs,
    attempts,
    retryDelayMs: 0,
    signal,
  });
}

test("resolves PTR SRV TXT and A records and builds the loopback MCP URL", async () => {
  const socket = new FakeSocket();
  socket.responder = standardResponder({
    a: aRecord("10.20.30.40"),
  });

  const url = await resolveWith(socket);

  assert.equal(url, "http://127.0.0.1:41234/mcp");
  assert.equal(socket.closed, 1);
  assert.deepEqual(
    socket.sent.map((packet) => packet.questions.map((question) => question.type)),
    [[DNS_TYPE_PTR], [DNS_TYPE_SRV, DNS_TYPE_TXT], [DNS_TYPE_A]],
  );
  assert.deepEqual(
    socket.sent[0].questions.map((question) => question.name),
    [SERVICE_TYPE.slice(0, -1)],
  );
  assert.deepEqual(
    socket.sent[1].questions.map((question) => question.name),
    [INSTANCE_FULL_NAME.slice(0, -1), INSTANCE_FULL_NAME.slice(0, -1)],
  );
  assert.deepEqual(
    socket.sent[2].questions.map((question) => question.name),
    ["hue-host.local"],
  );
  assert.ok(socket.sent.every((packet) => packet.port === MDNS_PORT));
  assert.ok(socket.sent.every((packet) => packet.address === MDNS_ADDRESS));
  assert.deepEqual(socket.multicastInterfaces, [MDNS_MULTICAST_INTERFACE]);
  assert.equal(MDNS_MULTICAST_INTERFACE, "127.0.0.1");
  assert.ok(socket.interfaceSetBeforeSend.every((ready) => ready));
});

test("works with sockets that do not implement setMulticastInterface", async () => {
  const socket = new FakeSocket(false);
  socket.responder = standardResponder();

  const url = await resolveWith(socket);

  assert.equal(url, "http://127.0.0.1:41234/mcp");
  assert.equal(socket.multicastInterfaces.length, 0);
  assert.equal(socket.closed, 1);
});

test("accepts compressed DNS names and parses typed records", () => {
  const service = encodeTestName(SERVICE_TYPE);
  const instance = encodeTestName(INSTANCE_FULL_NAME);
  const ptrRdataOffset = 12 + service.length + 10;
  const record1 = [
    ...service,
    0,
    DNS_TYPE_PTR,
    0,
    1,
    0,
    0,
    0,
    120,
    0,
    instance.length,
    ...instance,
  ];
  const targetName = encodeTestName("hue-host.local");
  const pointer = [0xc0 | (ptrRdataOffset >> 8), ptrRdataOffset & 0xff];
  const record2 = [
    ...pointer,
    0,
    DNS_TYPE_SRV,
    0,
    1,
    0,
    0,
    0,
    120,
    0,
    6 + targetName.length,
    0,
    0,
    0,
    0,
    0x23,
    0x28,
    ...targetName,
  ];
  const txtData = encodeTxt(["path=/mcp", "v=1"]);
  const record3 = [
    ...pointer,
    0,
    DNS_TYPE_TXT,
    0,
    1,
    0,
    0,
    0,
    120,
    0,
    txtData.length,
    ...txtData,
  ];
  const message = Uint8Array.from([
    0,
    0,
    0x84,
    0,
    0,
    0,
    0,
    3,
    0,
    0,
    0,
    0,
    ...record1,
    ...record2,
    ...record3,
  ]);

  const parsed = parseDnsMessage(message);

  assert.equal(parsed.records.length, 3);
  assert.equal(parsed.records[0].ptr, INSTANCE_FULL_NAME.slice(0, -1));
  assert.equal(parsed.records[1].name, INSTANCE_FULL_NAME.slice(0, -1));
  assert.equal(parsed.records[1].srv?.port, 9000);
  assert.equal(parsed.records[1].srv?.target, "hue-host.local");
  assert.equal(parsed.records[2].name, INSTANCE_FULL_NAME.slice(0, -1));
  assert.deepEqual(parsed.records[2].txt, ["path=/mcp", "v=1"]);
});

test("rejects a PTR record for another instance", async () => {
  const socket = new FakeSocket();
  socket.responder = standardResponder({
    ptr: ptrRecord("Other Service._hue-lights-mcp._tcp.local."),
  });

  const url = await resolveWith(socket, 5, 2);

  assert.equal(url, null);
  assert.equal(socket.sent.length, 2);
  assert.deepEqual(
    socket.sent.map((packet) => packet.questions[0].type),
    [DNS_TYPE_PTR, DNS_TYPE_PTR],
  );
  assert.equal(socket.closed, 1);
});

test("rejects missing and malformed TXT records", async () => {
  const cases: Array<{ name: string; txt: ResponseRecord | null }> = [
    { name: "missing", txt: null },
    { name: "empty", txt: txtRecord([]) },
    { name: "missing path", txt: txtRecord(["v=1"]) },
    { name: "wrong path", txt: txtRecord(["path=/other", "v=1"]) },
    { name: "missing version", txt: txtRecord(["path=/mcp"]) },
    { name: "wrong version", txt: txtRecord(["path=/mcp", "v=2"]) },
    { name: "malformed entry", txt: txtRecord(["path=/mcp", "v=1", "broken"]) },
  ];
  for (const item of cases) {
    const socket = new FakeSocket();
    socket.responder = standardResponder({ txt: item.txt });
    const url = await resolveWith(socket, 5, 1);
    assert.equal(url, null, `expected null for ${item.name}`);
    assert.equal(socket.closed, 1, `expected close for ${item.name}`);
  }
  assert.equal(validateTxtEntries(["path=/mcp", "v=1"]).version, "1");
  assert.throws(() => validateTxtEntries([]));
  assert.throws(() => validateTxtEntries(["path=/mcp", "v=1", "malformed"]));
});

test("bounds unanswered DNS queries by attempts and timeout", async () => {
  const socket = new FakeSocket();
  socket.responder = undefined;

  const url = await resolveWith(socket, 5, 3);

  assert.equal(url, null);
  assert.equal(socket.sent.length, 3);
  assert.ok(socket.sent.every((packet) => packet.questions[0].type === DNS_TYPE_PTR));
  assert.equal(socket.closed, 1);
});

test("aborting a query ends the wait without further attempts", async () => {
  const socket = new FakeSocket();
  const controller = new AbortController();
  socket.responder = () => {
    controller.abort();
    return undefined;
  };

  const url = await resolveHueLightsMcp({
    createSocket: () => socket,
    timeoutMs: 5_000,
    attempts: 5,
    retryDelayMs: 10,
    signal: controller.signal,
  });

  assert.equal(url, null);
  assert.equal(socket.sent.length, 1);
  assert.equal(socket.closed, 1);
});

test("rejects invalid SRV ports and buildLoopbackMcpUrl rejects out-of-range ports", async () => {
  const socket = new FakeSocket();
  socket.responder = standardResponder({ srv: srvRecord(0) });

  const url = await resolveWith(socket);

  assert.equal(url, null);
  assert.throws(() => buildLoopbackMcpUrl(0));
  assert.throws(() => buildLoopbackMcpUrl(65536));
});
