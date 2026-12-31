package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestPluginBunModules(t *testing.T) {
	args := positionalArgs()
	if len(args) < 3 {
		t.Fatalf("expected bun binary, shared bundle, and test files, got %v", args)
	}
	bun := resolveInput(t, args[0])
	sharedBundle := resolveInput(t, args[1])
	tsconfigPath := filepath.Join(t.TempDir(), "tsconfig.json")
	relativeBundle, err := filepath.Rel(filepath.Dir(tsconfigPath), sharedBundle)
	if err != nil {
		t.Fatalf("compute relative shared bundle path: %v", err)
	}
	config := map[string]any{
		"compilerOptions": map[string]any{
			"baseUrl": ".",
			"paths": map[string][]string{
				"libmcp-opencode": {filepath.ToSlash(relativeBundle)},
			},
		},
	}
	encoded, err := json.Marshal(config)
	if err != nil {
		t.Fatalf("encode tsconfig: %v", err)
	}
	if err := os.WriteFile(tsconfigPath, encoded, 0o600); err != nil {
		t.Fatalf("write tsconfig: %v", err)
	}
	for _, raw := range args[2:] {
		testFile := resolveInput(t, raw)
		t.Run(filepath.Base(testFile), func(t *testing.T) {
			cmd := bunTestCommand(bun, "test", testFile, "--tsconfig-override="+tsconfigPath)
			out, err := cmd.CombinedOutput()
			if err != nil {
				t.Fatalf("bun test %s failed: %v\n%s", testFile, err, out)
			}
			t.Log(string(out))
		})
	}
}
