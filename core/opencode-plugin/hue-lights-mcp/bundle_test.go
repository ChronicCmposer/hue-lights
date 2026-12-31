package main

import (
	"bytes"
	"os"
	"testing"
)

func TestPluginBundleKeepsNodeDgramExternal(t *testing.T) {
	args := positionalArgs()
	if len(args) != 1 {
		t.Fatalf("expected plugin bundle, got %v", args)
	}
	bundled, err := os.ReadFile(resolveInput(t, args[0]))
	if err != nil {
		t.Fatalf("read bundle: %v", err)
	}
	for _, needle := range [][]byte{
		[]byte("createMcpDiscoveryPlugin"),
		[]byte("resolveMdnsService"),
		[]byte("node:dgram"),
		[]byte("hue-lights-mcp"),
		[]byte("hue-lights"),
		[]byte("_hue-lights-mcp._tcp.local."),
		[]byte("Hue Lights MCP"),
		[]byte("2026-07-28"),
		[]byte("http://127.0.0.1:"),
		[]byte("hue-lights scheduled jobs "),
		[]byte("automation_create"),
		[]byte("hue.scheduled_job.finished"),
	} {
		if !bytes.Contains(bundled, needle) {
			t.Fatalf("bundle missing %q", needle)
		}
	}
	if bytes.Contains(bundled, []byte("node_modules/@opencode/plugin")) {
		t.Fatalf("bundle inlined @opencode/plugin")
	}
	if bytes.Contains(bundled, []byte("node_modules")) {
		t.Fatalf("bundle inlined node_modules")
	}
}
