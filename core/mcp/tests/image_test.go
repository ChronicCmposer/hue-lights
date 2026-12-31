package mcp_image_test

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"debug/elf"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"testing"
)

type manifestEntry struct {
	Config   string   `json:"Config"`
	RepoTags []string `json:"RepoTags"`
	Layers   []string `json:"Layers"`
}

type imageConfig struct {
	Architecture string `json:"architecture"`
	OS           string `json:"os"`
	Config       struct {
		Entrypoint []string `json:"Entrypoint"`
		Env        []string `json:"Env"`
	} `json:"config"`
}

type tarEntry struct {
	mode    os.FileMode
	regular bool
	data    []byte
}

func resolveImageTar(t *testing.T) string {
	t.Helper()
	archivePath := os.Getenv("MCP_IMAGE_TAR")
	if archivePath == "" {
		t.Fatal("MCP_IMAGE_TAR is not set")
	}
	if _, err := os.Stat(archivePath); err == nil {
		return archivePath
	}
	for _, root := range []string{
		filepath.Join(os.Getenv("TEST_SRCDIR"), os.Getenv("TEST_WORKSPACE")),
		os.Getenv("TEST_SRCDIR"),
	} {
		if root == "" || root == string(os.PathSeparator) {
			continue
		}
		candidate := filepath.Join(root, archivePath)
		if _, err := os.Stat(candidate); err == nil {
			return candidate
		}
	}
	t.Fatalf("image archive %s not found", archivePath)
	return ""
}

func readTar(t *testing.T, reader io.Reader) map[string]tarEntry {
	t.Helper()
	archive := tar.NewReader(reader)
	entries := map[string]tarEntry{}
	for {
		header, err := archive.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			t.Fatalf("read tar: %v", err)
		}
		data, err := io.ReadAll(archive)
		if err != nil {
			t.Fatalf("read %s: %v", header.Name, err)
		}
		entries[header.Name] = tarEntry{
			mode:    header.FileInfo().Mode(),
			regular: header.Typeflag == tar.TypeReg || header.Typeflag == tar.TypeRegA,
			data:    data,
		}
	}
	return entries
}

func openImageTar(t *testing.T) map[string]tarEntry {
	t.Helper()
	archivePath := resolveImageTar(t)
	file, err := os.Open(archivePath)
	if err != nil {
		t.Fatalf("open image archive: %v", err)
	}
	defer file.Close()
	return readTar(t, file)
}

func decodeManifest(t *testing.T, outer map[string]tarEntry) manifestEntry {
	t.Helper()
	manifestData, ok := outer["manifest.json"]
	if !ok {
		t.Fatal("image archive is missing manifest.json")
	}
	var manifests []manifestEntry
	if err := json.Unmarshal(manifestData.data, &manifests); err != nil {
		t.Fatalf("decode manifest.json: %v", err)
	}
	if len(manifests) != 1 {
		t.Fatalf("manifest entries = %d, want 1", len(manifests))
	}
	return manifests[0]
}

func TestImageTarMetadata(t *testing.T) {
	outer := openImageTar(t)
	manifest := decodeManifest(t, outer)
	if want := []string{"hue-lights-mcp:latest"}; !reflect.DeepEqual(manifest.RepoTags, want) {
		t.Fatalf("image repo tags = %v, want %v", manifest.RepoTags, want)
	}
	configData, ok := outer[manifest.Config]
	if !ok {
		t.Fatalf("image archive is missing config %s", manifest.Config)
	}
	var config imageConfig
	if err := json.Unmarshal(configData.data, &config); err != nil {
		t.Fatalf("decode image config: %v", err)
	}
	if config.Architecture != "arm64" {
		t.Fatalf("image architecture = %q, want arm64", config.Architecture)
	}
	if config.OS != "linux" {
		t.Fatalf("image os = %q, want linux", config.OS)
	}
	if want := []string{"/bin/hue-lights-mcp"}; !reflect.DeepEqual(config.Config.Entrypoint, want) {
		t.Fatalf("image entrypoint = %v, want %v", config.Config.Entrypoint, want)
	}
	env := map[string]string{}
	for _, entry := range config.Config.Env {
		key, value, ok := strings.Cut(entry, "=")
		if !ok {
			t.Fatalf("image env entry %q is not KEY=VALUE", entry)
		}
		env[key] = value
	}
	wantEnv := map[string]string{
		"XDG_DATA_HOME":  "/data",
		"XDG_STATE_HOME": "/state",
	}
	if !reflect.DeepEqual(env, wantEnv) {
		t.Fatalf("image env = %v, want %v", env, wantEnv)
	}
}

func TestImageTarContainsStaticExecutable(t *testing.T) {
	outer := openImageTar(t)
	manifest := decodeManifest(t, outer)
	if len(manifest.Layers) != 1 {
		t.Fatalf("image layers = %d, want 1", len(manifest.Layers))
	}
	layerData, ok := outer[manifest.Layers[0]]
	if !ok {
		t.Fatalf("image archive is missing layer %s", manifest.Layers[0])
	}
	layerReader := io.Reader(bytes.NewReader(layerData.data))
	if bytes.HasPrefix(layerData.data, []byte{0x1f, 0x8b}) {
		gzipReader, err := gzip.NewReader(bytes.NewReader(layerData.data))
		if err != nil {
			t.Fatalf("open compressed layer: %v", err)
		}
		defer gzipReader.Close()
		layerReader = gzipReader
	}
	layer := readTar(t, layerReader)
	regularFiles := []string{}
	for name, entry := range layer {
		if entry.regular {
			regularFiles = append(regularFiles, name)
		}
	}
	sort.Strings(regularFiles)
	if want := []string{"bin/hue-lights-mcp"}; !reflect.DeepEqual(regularFiles, want) {
		t.Fatalf("image regular files = %v, want %v", regularFiles, want)
	}
	binaryEntry, ok := layer["bin/hue-lights-mcp"]
	if !ok || !binaryEntry.regular {
		t.Fatal("image is missing regular file /bin/hue-lights-mcp")
	}
	if perm := binaryEntry.mode.Perm(); perm != 0o755 {
		t.Fatalf("/bin/hue-lights-mcp mode = %04o, want 0755", perm)
	}
	elfFile, err := elf.NewFile(bytes.NewReader(binaryEntry.data))
	if err != nil {
		t.Fatalf("decode /bin/hue-lights-mcp as ELF: %v", err)
	}
	defer elfFile.Close()
	if elfFile.Machine != elf.EM_AARCH64 {
		t.Fatalf("/bin/hue-lights-mcp ELF machine = %v, want AArch64", elfFile.Machine)
	}
	for _, program := range elfFile.Progs {
		if program.Type == elf.PT_INTERP {
			t.Fatal("/bin/hue-lights-mcp must be static for a scratch image")
		}
	}
	imports, err := elfFile.ImportedLibraries()
	if err != nil {
		t.Fatalf("read /bin/hue-lights-mcp imports: %v", err)
	}
	if len(imports) != 0 {
		t.Fatalf("/bin/hue-lights-mcp imports = %v, want none", imports)
	}
}
