package main

import (
	"bytes"
	"os"
	"testing"
)

func TestPluginBundleExternals(t *testing.T) {
	args := positionalArgs()
	if len(args) != 1 {
		t.Fatalf("expected plugin bundle, got %v", args)
	}
	bundled, err := os.ReadFile(resolveInput(t, args[0]))
	if err != nil {
		t.Fatalf("read bundle: %v", err)
	}
	for _, needle := range [][]byte{
		[]byte("from \"@opencode/plugin/effect\""),
		[]byte("from \"effect\""),
		[]byte("hue_lights_commit"),
		[]byte("hue_lights_bump_patch"),
		[]byte("hue_lights_release_build"),
		[]byte("hue_lights_release_publish"),
		[]byte("//:hue_lights_linux_aarch64_musl"),
	} {
		if !bytes.Contains(bundled, needle) {
			t.Fatalf("bundle missing %q", needle)
		}
	}
	if bytes.Contains(bundled, []byte("node_modules/@opencode/plugin")) {
		t.Fatalf("bundle inlined @opencode/plugin")
	}
}
