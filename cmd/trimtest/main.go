// Command trimtest runs the prebuilt trimtest binary, so that the go command can install it:
//
//	go install github.com/RabinApps/trimtest/cmd/trimtest@latest
//
// or, as a tool of a module, `go get -tool github.com/RabinApps/trimtest/cmd/trimtest` and then `go tool trimtest`.
//
// The first run downloads the release archive for this platform, checks it against the release's SHA256SUMS and keeps
// the binary in the user cache directory. TRIMTEST_BASE_URL overrides where the release files are read from.
// This program must never exit 0 without having run the binary.
//
// Documentation: https://trimtest.dev. Source: https://github.com/RabinApps/trimtest. Issues:
// https://github.com/RabinApps/trimtest/issues. Support the project: https://trimtest.dev/project/support/.
// Sponsored by SupDesk (https://supdesk.app).
package main

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

// version is the release that is downloaded. It is the workspace version in Cargo.toml, plus the suffix of a
// pre-release tag (a test and packaging/go/check-version.sh check that). It is written here because the build information names the user's module under `go tool`.
const version = "0.1.10-dev"

const releases = "https://github.com/RabinApps/trimtest/releases/download/v"

// Far above the size of a release archive or of the binary; they only bound what a broken server can send.
const maxArchive, maxBinary = 256 << 20, 512 << 20

// The platform whose binary is wanted. The tests change it.
var goos, goarch = runtime.GOOS, runtime.GOARCH

func main() {
	binary, err := install()
	if err == nil {
		// Does not return when the binary runs.
		err = run(binary, os.Args[1:])
		err = fmt.Errorf("could not run %s: %w (delete it to download it again)", binary, err)
	}
	fmt.Fprintln(os.Stderr, "trimtest:", err)
	os.Exit(1)
}

// target names the release build for a platform, as in .github/workflows/release.yml. Linux gets the static musl
// build, which runs on Alpine and older distributions too.
func target(goos, goarch string) (string, bool) {
	arch, ok := map[string]string{"amd64": "x86_64", "arm64": "aarch64"}[goarch]
	suffix, known := map[string]string{"linux": "unknown-linux-musl", "darwin": "apple-darwin", "windows": "pc-windows-msvc"}[goos]
	return arch + "-" + suffix, ok && known
}

// install returns the path of the cached binary, downloading it first if it is not there.
func install() (string, error) {
	triple, ok := target(goos, goarch)
	if !ok {
		return "", fmt.Errorf("there is no prebuilt binary for %s/%s: see https://trimtest.dev/start/install/", goos, goarch)
	}
	name, exe, extension := "trimtest-"+triple, "trimtest", ".tar.gz"
	if goos == "windows" {
		exe, extension = "trimtest.exe", ".zip"
	}
	cache, err := os.UserCacheDir()
	if err != nil {
		return "", fmt.Errorf("no cache directory to keep the binary in: %w", err)
	}
	// By platform too: machines of different platforms may share a cache, such as a home directory on a network.
	binary := filepath.Join(cache, "trimtest", version, triple, exe)
	if info, err := os.Stat(binary); err == nil && info.Mode().IsRegular() {
		return binary, nil
	}

	base := os.Getenv("TRIMTEST_BASE_URL")
	if base == "" {
		base = releases + version
	}
	base = strings.TrimSuffix(base, "/")
	fmt.Fprintf(os.Stderr, "trimtest: downloading %s%s from %s\n", name, extension, base)
	sums, err := download(base + "/SHA256SUMS")
	if err != nil {
		return "", err
	}
	want, ok := checksum(sums, name+extension)
	if !ok {
		return "", fmt.Errorf("SHA256SUMS has no checksum for %s%s", name, extension)
	}
	archive, err := download(base + "/" + name + extension)
	if err != nil {
		return "", err
	}
	if sum := sha256.Sum256(archive); !strings.EqualFold(hex.EncodeToString(sum[:]), want) {
		return "", fmt.Errorf("checksum mismatch for %s%s (expected %s, got %x); not installing", name, extension, want, sum)
	}
	data, err := extract(archive, extension, name+"/"+exe)
	if err != nil {
		return "", fmt.Errorf("%s%s: %w", name, extension, err)
	}
	if err := write(binary, data); err != nil {
		return "", fmt.Errorf("could not keep the binary: %w", err)
	}
	return binary, nil
}

func download(url string) ([]byte, error) {
	client := http.Client{Timeout: 10 * time.Minute}
	response, err := client.Get(url)
	if err != nil {
		return nil, fmt.Errorf("could not download: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		hint := ""
		if response.StatusCode == http.StatusNotFound {
			hint = ". Is v" + version + " released? A new release's files take a few minutes to appear"
		}
		return nil, fmt.Errorf("could not download %s: %s%s", url, response.Status, hint)
	}
	data, err := readAll(response.Body, maxArchive)
	if err != nil {
		return nil, fmt.Errorf("could not download %s: %w", url, err)
	}
	return data, nil
}

func readAll(r io.Reader, limit int64) ([]byte, error) {
	data, err := io.ReadAll(io.LimitReader(r, limit+1))
	if err == nil && int64(len(data)) > limit {
		err = fmt.Errorf("larger than %d bytes", limit)
	}
	return data, err
}

// checksum finds a file's hash in the `<hash>  <file>` lines of SHA256SUMS.
func checksum(sums []byte, file string) (string, bool) {
	for _, line := range strings.Split(string(sums), "\n") {
		if fields := strings.Fields(line); len(fields) == 2 && strings.TrimPrefix(fields[1], "*") == file {
			return fields[0], true
		}
	}
	return "", false
}

// extract reads the one file wanted out of a release archive, so nothing else in it can be written anywhere.
func extract(archive []byte, extension, member string) ([]byte, error) {
	missing := errors.New("the archive does not contain " + member)
	if extension == ".zip" {
		files, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
		if err != nil {
			return nil, err
		}
		for _, file := range files.File {
			// Windows PowerShell writes zip entries with backslashes.
			if strings.ReplaceAll(file.Name, `\`, "/") != member || !file.Mode().IsRegular() {
				continue
			}
			r, err := file.Open()
			if err != nil {
				return nil, err
			}
			defer r.Close()
			return readAll(r, maxBinary)
		}
		return nil, missing
	}
	gz, err := gzip.NewReader(bytes.NewReader(archive))
	if err != nil {
		return nil, err
	}
	files := tar.NewReader(gz)
	for {
		header, err := files.Next()
		if err == io.EOF {
			return nil, missing
		}
		if err != nil {
			return nil, err
		}
		if header.Name == member && header.Typeflag == tar.TypeReg {
			return readAll(files, maxBinary)
		}
	}
}

// write puts the binary in place with a rename, so that a run alongside this one, or after an interrupted one, never
// finds part of a file.
func write(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	file, err := os.CreateTemp(filepath.Dir(path), ".download-*")
	if err != nil {
		return err
	}
	// Fails harmlessly once the file has been renamed.
	defer os.Remove(file.Name())
	_, err = file.Write(data)
	if goos != "windows" {
		err = errors.Join(err, file.Chmod(0o755))
	}
	if err := errors.Join(err, file.Sync(), file.Close()); err != nil {
		return err
	}
	if err := os.Rename(file.Name(), path); err != nil {
		// Another first run got there, and Windows does not replace a program that is running.
		if info, statErr := os.Stat(path); statErr == nil && info.Mode().IsRegular() && info.Size() == int64(len(data)) {
			return nil
		}
		return err
	}
	return nil
}
