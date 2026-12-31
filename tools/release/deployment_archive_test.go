package release_test

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"debug/elf"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

const deploymentArchiveName = "hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz"

type deploymentEntry struct {
	mode    os.FileMode
	size    int64
	content []byte
}

func findRunfile(t *testing.T, relative string) string {
	t.Helper()
	srcDir := os.Getenv("TEST_SRCDIR")
	if srcDir != "" {
		workspace := os.Getenv("TEST_WORKSPACE")
		candidates := []string{}
		if workspace != "" {
			candidates = append(candidates, filepath.Join(srcDir, workspace, relative))
		}
		candidates = append(candidates, filepath.Join(srcDir, relative))
		entries, err := os.ReadDir(srcDir)
		if err == nil {
			for _, entry := range entries {
				candidates = append(candidates, filepath.Join(srcDir, entry.Name(), relative))
			}
		}
		for _, candidate := range candidates {
			if _, err := os.Stat(candidate); err == nil {
				return candidate
			}
		}
	}
	if _, err := os.Stat(relative); err == nil {
		return relative
	}
	t.Fatalf("runfile %s not found", relative)
	return ""
}

func resolveDeploymentArchive(t *testing.T) string {
	t.Helper()
	archivePath := os.Getenv("DEPLOYMENT_ARCHIVE")
	if archivePath == "" {
		t.Fatal("DEPLOYMENT_ARCHIVE is not set")
	}
	if _, err := os.Stat(archivePath); err == nil {
		return archivePath
	}
	return findRunfile(t, archivePath)
}

func readDeploymentArchive(t *testing.T, archivePath string) map[string]deploymentEntry {
	t.Helper()
	file, err := os.Open(archivePath)
	if err != nil {
		t.Fatalf("open deployment archive: %v", err)
	}
	defer file.Close()
	gz, err := gzip.NewReader(file)
	if err != nil {
		t.Fatalf("gzip reader: %v", err)
	}
	defer gz.Close()
	reader := tar.NewReader(gz)
	entries := map[string]deploymentEntry{}
	for {
		header, err := reader.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			t.Fatalf("tar next: %v", err)
		}
		data, err := io.ReadAll(reader)
		if err != nil {
			t.Fatalf("read %s: %v", header.Name, err)
		}
		entries[header.Name] = deploymentEntry{
			mode:    header.FileInfo().Mode(),
			size:    header.Size,
			content: data,
		}
	}
	return entries
}

func TestDeploymentArchiveLayout(t *testing.T) {
	archivePath := resolveDeploymentArchive(t)
	entries := readDeploymentArchive(t, archivePath)
	required := []string{
		"BUILD-INFO.txt",
		"deploy",
		"hue-lights-mcp-container.tar",
		"plugins/hue-lights-mcp/index.js",
		"systemd/hue-lights-mcp.service",
	}
	expectedFiles := map[string]bool{}
	for _, name := range required {
		expectedFiles[name] = true
		if _, ok := entries[name]; !ok {
			t.Fatalf("deployment archive missing %q", name)
		}
	}
	for name, entry := range entries {
		if entry.mode.IsDir() {
			continue
		}
		if !expectedFiles[name] {
			t.Fatalf("deployment archive contains unexpected file %q", name)
		}
	}
	if _, ok := entries["README.md"]; ok {
		t.Fatal("deployment archive must not contain README.md")
	}
	for _, directory := range []string{"plugins/", "plugins/hue-lights-mcp/", "systemd/"} {
		found := false
		for name, entry := range entries {
			if strings.TrimSuffix(name, "/") == strings.TrimSuffix(directory, "/") && entry.mode.IsDir() {
				found = true
				break
			}
		}
		if !found {
			t.Fatalf("deployment archive missing directory %q", directory)
		}
	}
	if mode := entries["deploy"].mode.Perm(); mode != 0o755 {
		t.Fatalf("deploy mode = %04o, want 0755", mode)
	}
	for _, name := range []string{
		"BUILD-INFO.txt",
		"hue-lights-mcp-container.tar",
		"plugins/hue-lights-mcp/index.js",
		"systemd/hue-lights-mcp.service",
	} {
		if mode := entries[name].mode.Perm(); mode != 0o644 {
			t.Fatalf("%s mode = %04o, want 0644", name, mode)
		}
	}
	buildInfo := string(entries["BUILD-INFO.txt"].content)
	if !strings.Contains(buildInfo, "GIT_TAG=") || !strings.Contains(buildInfo, "GIT_COMMIT=") {
		t.Fatalf("BUILD-INFO.txt missing provenance fields: %q", buildInfo)
	}
	deployBinary := entries["deploy"].content
	elfFile, err := elf.NewFile(bytes.NewReader(deployBinary))
	if err != nil {
		t.Fatalf("decode deploy as ELF: %v", err)
	}
	defer elfFile.Close()
	if elfFile.Machine != elf.EM_AARCH64 {
		t.Fatalf("deploy ELF machine = %v, want AArch64", elfFile.Machine)
	}
	for _, program := range elfFile.Progs {
		if program.Type == elf.PT_INTERP {
			t.Fatal("deploy binary must be static")
		}
	}
	plugin := string(entries["plugins/hue-lights-mcp/index.js"].content)
	if !strings.Contains(plugin, "_hue-lights-mcp._tcp.local.") {
		t.Fatal("plugin bundle is missing the Hue MCP mDNS service identity")
	}
	unit := string(entries["systemd/hue-lights-mcp.service"].content)
	for _, fragment := range []string{
		"LoadCredentialEncrypted=hue-lights-mcp-env:/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred",
		"--env-file ${CREDENTIALS_DIRECTORY}/hue-lights-mcp-env",
		"src=/var/lib/hue-lights-mcp/state,dst=/state",
		"src=/var/lib/hue-lights-mcp/data,dst=/data",
		"hue-lights-mcp:latest hue-lights-mcp",
	} {
		if !strings.Contains(unit, fragment) {
			t.Fatalf("unit is missing %q", fragment)
		}
	}
	if strings.Contains(unit, "systemctl") {
		t.Fatal("unit must not reference systemctl")
	}
	container := entries["hue-lights-mcp-container.tar"].content
	if len(container) == 0 {
		t.Fatal("container image archive is empty")
	}
	if !bytes.Contains(container, []byte("hue-lights-mcp:latest")) {
		t.Fatal("container image archive is missing the hue-lights-mcp:latest tag")
	}
}

func fileDigest(t *testing.T, path string) [32]byte {
	t.Helper()
	file, err := os.Open(path)
	if err != nil {
		t.Fatalf("open %s: %v", path, err)
	}
	defer file.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		t.Fatalf("hash %s: %v", path, err)
	}
	var digest [32]byte
	copy(digest[:], hash.Sum(nil))
	return digest
}

func TestPublishIncludesDeploymentArchive(t *testing.T) {
	targetsPath := findRunfile(t, "publish/targets.txt")
	targetsData, err := os.ReadFile(targetsPath)
	if err != nil {
		t.Fatalf("read publish targets: %v", err)
	}
	targets := string(targetsData)
	if !strings.Contains(targets, "//:hue_lights_mcp_linux_aarch64_musl_deployment") {
		t.Fatalf("publish targets missing deployment archive: %q", targets)
	}
	published := findRunfile(t, filepath.Join("releases", deploymentArchiveName))
	archivePath := resolveDeploymentArchive(t)
	if fileDigest(t, published) != fileDigest(t, archivePath) {
		t.Fatalf("published archive %s does not match deployment archive %s", published, archivePath)
	}
}
