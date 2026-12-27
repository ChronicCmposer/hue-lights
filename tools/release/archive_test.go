package release_test

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

type entry struct {
	mode    os.FileMode
	size    int64
	content []byte
}

func readArchive(t *testing.T, archivePath string) map[string]entry {
	t.Helper()
	file, err := os.Open(archivePath)
	if err != nil {
		t.Fatalf("open archive: %v", err)
	}
	defer file.Close()
	gz, err := gzip.NewReader(file)
	if err != nil {
		t.Fatalf("gzip reader: %v", err)
	}
	defer gz.Close()
	reader := tar.NewReader(gz)
	entries := map[string]entry{}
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
		entries[header.Name] = entry{
			mode:    header.FileInfo().Mode(),
			size:    header.Size,
			content: data,
		}
	}
	return entries
}

func TestReleaseArchiveLayout(t *testing.T) {
	archivePath := os.Getenv("RELEASE_ARCHIVE")
	if archivePath == "" {
		t.Fatal("RELEASE_ARCHIVE is not set")
	}
	if _, err := os.Stat(archivePath); err != nil {
		roots := []string{}
		if srcDir := os.Getenv("TEST_SRCDIR"); srcDir != "" {
			roots = append(roots, filepath.Join(srcDir, os.Getenv("TEST_WORKSPACE")))
			roots = append(roots, srcDir)
		}
		for _, root := range roots {
			candidate := filepath.Join(root, archivePath)
			if _, statErr := os.Stat(candidate); statErr == nil {
				archivePath = candidate
				break
			}
		}
	}
	entries := readArchive(t, archivePath)
	expected := []string{"BUILD-INFO.txt", "README.md", "bin/", "bin/hue-harness"}
	if len(entries) != len(expected) {
		t.Fatalf("archive entries = %d, want %d: %v", len(entries), len(expected), entries)
	}
	for _, name := range expected {
		if _, ok := entries[name]; !ok {
			t.Fatalf("archive missing %q", name)
		}
	}
	if !entries["bin/"].mode.IsDir() {
		t.Fatalf("bin/ is not a directory: %v", entries["bin/"].mode)
	}
	if entries["bin/hue-harness"].mode.Perm()&0111 == 0 {
		t.Fatalf("bin/hue-harness is not executable: %v", entries["bin/hue-harness"].mode)
	}
	if entries["README.md"].mode.Perm() != 0644 {
		t.Fatalf("README.md mode = %v, want 0644", entries["README.md"].mode.Perm())
	}
	buildInfo := string(entries["BUILD-INFO.txt"].content)
	if !strings.Contains(buildInfo, "GIT_TAG=") || !strings.Contains(buildInfo, "GIT_COMMIT=") {
		t.Fatalf("BUILD-INFO.txt missing provenance fields: %q", buildInfo)
	}
	binary := entries["bin/hue-harness"].content
	if len(binary) < 20 || !bytes.Equal(binary[:4], []byte{0x7f, 'E', 'L', 'F'}) {
		t.Fatalf("bin/hue-harness is not an ELF binary")
	}
	if machine := uint16(binary[18]) | uint16(binary[19])<<8; machine != 183 {
		t.Fatalf("bin/hue-harness ELF machine = %d, want 183 (AArch64)", machine)
	}
	if entries["bin/hue-harness"].size != int64(len(binary)) {
		t.Fatalf("bin/hue-harness size mismatch: header %d, content %d", entries["bin/hue-harness"].size, len(binary))
	}
}
