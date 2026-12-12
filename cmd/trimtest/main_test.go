package main

import (
	"archive/tar"
	"archive/zip"
	"bufio"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

// This test binary plays three parts: the tests, the launcher under test (a copy of it run with
// TRIMTEST_TEST_LAUNCHER) and the downloaded trimtest (a copy named `trimtest`, served in the archive).
func TestMain(m *testing.M) {
	if strings.TrimSuffix(filepath.Base(os.Args[0]), ".exe") == "trimtest" {
		if os.Getenv("FAKE_WAIT") != "" {
			signals := make(chan os.Signal, 1)
			signal.Notify(signals, syscall.SIGTERM)
			fmt.Println("waiting")
			select {
			case <-signals:
				fmt.Println("got it")
				os.Exit(5)
			case <-time.After(30 * time.Second):
				os.Exit(1)
			}
		}
		fmt.Printf("ran %q\n", os.Args[1:])
		code, _ := strconv.Atoi(os.Getenv("FAKE_EXIT"))
		os.Exit(code)
	}
	if os.Getenv("TRIMTEST_TEST_LAUNCHER") != "" {
		if p := os.Getenv("TRIMTEST_TEST_PLATFORM"); p != "" {
			goos, goarch, _ = strings.Cut(p, "/")
		}
		main()
		os.Exit(0)
	}
	os.Exit(m.Run())
}

// archive packs files the way release.yml does: a zip for Windows, a tar.gz otherwise.
func archive(t *testing.T, name string, files map[string][]byte) []byte {
	t.Helper()
	var out bytes.Buffer
	if strings.HasSuffix(name, ".zip") {
		w := zip.NewWriter(&out)
		for path, data := range files {
			f, err := w.Create(path)
			if err != nil {
				t.Fatal(err)
			}
			f.Write(data)
		}
		if err := w.Close(); err != nil {
			t.Fatal(err)
		}
		return out.Bytes()
	}
	gz := gzip.NewWriter(&out)
	w := tar.NewWriter(gz)
	for path, data := range files {
		if err := w.WriteHeader(&tar.Header{Name: path, Mode: 0o755, Size: int64(len(data)), Typeflag: tar.TypeReg}); err != nil {
			t.Fatal(err)
		}
		w.Write(data)
	}
	if err := errors.Join(w.Close(), gz.Close()); err != nil {
		t.Fatal(err)
	}
	return out.Bytes()
}

// release is a GitHub release stood in for by a local server.
type release struct {
	mu       sync.Mutex
	files    map[string][]byte
	requests int
	url      string
	name     string // this platform's archive
}

func newRelease(t *testing.T) *release {
	t.Helper()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	self, err := os.ReadFile(exe)
	if err != nil {
		t.Fatal(err)
	}
	triple, ok := target(runtime.GOOS, runtime.GOARCH)
	if !ok {
		t.Fatalf("no target for %s/%s", runtime.GOOS, runtime.GOARCH)
	}
	dir, bin, ext := "trimtest-"+triple, "trimtest", ".tar.gz"
	if runtime.GOOS == "windows" {
		bin, ext = "trimtest.exe", ".zip"
	}
	r := &release{name: dir + ext, files: map[string][]byte{}}
	r.publish(r.name, archive(t, r.name, map[string][]byte{dir + "/LICENSE": []byte("MIT"), dir + "/" + bin: self}))
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		r.mu.Lock()
		defer r.mu.Unlock()
		r.requests++
		data, ok := r.files[strings.TrimPrefix(req.URL.Path, "/")]
		if !ok {
			http.NotFound(w, req)
			return
		}
		w.Write(data)
	}))
	t.Cleanup(server.Close)
	r.url = server.URL
	return r
}

// publish serves data under name, with a SHA256SUMS that matches it.
func (r *release) publish(name string, data []byte) {
	r.files[name] = data
	r.files["SHA256SUMS"] = []byte(fmt.Sprintf("%064d  other.zip\n%x  %s\n", 0, sha256.Sum256(data), name))
}

type result struct {
	code           int
	stdout, stderr string
}

// launcher is the launcher with its cache under home, not yet started.
func launcher(t *testing.T, home, url string, env []string, args ...string) *exec.Cmd {
	t.Helper()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(exe, args...)
	cmd.Env = append(os.Environ(), "TRIMTEST_TEST_LAUNCHER=1", "TRIMTEST_BASE_URL="+url,
		// os.UserCacheDir reads one of these, depending on the operating system.
		"HOME="+home, "XDG_CACHE_HOME="+filepath.Join(home, "cache"), "LocalAppData="+filepath.Join(home, "local"))
	cmd.Env = append(cmd.Env, env...)
	return cmd
}

// launch runs the launcher to the end.
func launch(t *testing.T, home, url string, env []string, args ...string) result {
	t.Helper()
	cmd := launcher(t, home, url, env, args...)
	var stdout, stderr bytes.Buffer
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err := cmd.Run()
	var exit *exec.ExitError
	if err != nil && !errors.As(err, &exit) {
		t.Fatal(err)
	}
	return result{cmd.ProcessState.ExitCode(), stdout.String(), stderr.String()}
}

func cached(t *testing.T, home string) []string {
	t.Helper()
	var files []string
	filepath.WalkDir(home, func(path string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			files = append(files, path)
		}
		return nil
	})
	return files
}

func TestRunsTheDownloadedBinaryAndKeepsIt(t *testing.T) {
	r, home := newRelease(t), t.TempDir()
	for i := 0; i < 2; i++ {
		got := launch(t, home, r.url, nil, "select", "a b", "$c")
		if got.code != 0 || got.stdout != "ran [\"select\" \"a b\" \"$c\"]\n" {
			t.Fatalf("run %d: %+v", i, got)
		}
	}
	if r.requests != 2 {
		t.Errorf("%d requests, want the archive and SHA256SUMS once", r.requests)
	}
	// Machines of different platforms may share a cache, such as a home directory on a network.
	triple, _ := target(runtime.GOOS, runtime.GOARCH)
	want := filepath.Join("trimtest", version, triple)
	files := cached(t, home)
	if len(files) != 1 || !strings.HasSuffix(filepath.Dir(files[0]), want) {
		t.Errorf("cache holds %q, want only the binary, under %s", files, want)
	}
}

func TestASignalReachesTheBinary(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a process cannot be sent a signal on Windows")
	}
	r, home := newRelease(t), t.TempDir()
	cmd := launcher(t, home, r.url, []string{"FAKE_WAIT=1"})
	out, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	lines := bufio.NewScanner(out)
	if !lines.Scan() || lines.Text() != "waiting" {
		t.Fatalf("got %q", lines.Text())
	}
	if err := cmd.Process.Signal(syscall.SIGTERM); err != nil {
		t.Fatal(err)
	}
	if !lines.Scan() || lines.Text() != "got it" {
		t.Fatalf("got %q", lines.Text())
	}
	cmd.Wait()
	if code := cmd.ProcessState.ExitCode(); code != 5 {
		t.Fatalf("exit code %d", code)
	}
}

// Another first run may have put the binary there and be running it, which Windows does not let a rename replace.
func TestWritingOverARunningBinarySucceeds(t *testing.T) {
	r, home := newRelease(t), t.TempDir()
	launch(t, home, r.url, nil)
	files := cached(t, home)
	if len(files) != 1 {
		t.Fatalf("cache holds %q", files)
	}
	data, err := os.ReadFile(files[0])
	if err != nil {
		t.Fatal(err)
	}
	running := exec.Command(files[0])
	running.Env = append(os.Environ(), "FAKE_WAIT=1")
	out, err := running.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := running.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { running.Process.Kill(); running.Wait() }()
	if !bufio.NewScanner(out).Scan() {
		t.Fatal("the binary did not start")
	}
	if err := write(files[0], data); err != nil {
		t.Fatal(err)
	}
	if left := cached(t, home); len(left) != 1 {
		t.Errorf("cache holds %q", left)
	}
}

// Compress-Archive in Windows PowerShell writes backslashes in zip entry names.
func TestExtractReadsBackslashZipEntries(t *testing.T) {
	zipped := archive(t, "x.zip", map[string][]byte{`trimtest-x\trimtest.exe`: []byte("binary")})
	data, err := extract(zipped, ".zip", "trimtest-x/trimtest.exe")
	if err != nil || string(data) != "binary" {
		t.Fatalf("%q, %v", data, err)
	}
}

func TestExitCodePassesThrough(t *testing.T) {
	r := newRelease(t)
	got := launch(t, t.TempDir(), r.url, []string{"FAKE_EXIT=7"})
	if got.code != 7 {
		t.Fatalf("%+v", got)
	}
}

// refused checks a launch that must fail: nothing run, nothing cached, the reason given.
func refused(t *testing.T, r *release, env []string, reason string) {
	t.Helper()
	home := t.TempDir()
	got := launch(t, home, r.url, env)
	if got.code == 0 || got.stdout != "" || !strings.Contains(got.stderr, reason) {
		t.Fatalf("want a failure saying %q, got %+v", reason, got)
	}
	if files := cached(t, home); len(files) != 0 {
		t.Fatalf("cached %q", files)
	}
}

func TestTamperedArchiveIsRefused(t *testing.T) {
	r := newRelease(t)
	r.files[r.name] = append(r.files[r.name], "tampered"...)
	refused(t, r, nil, "checksum mismatch")
}

func TestArchiveMissingFromSHA256SUMSIsRefused(t *testing.T) {
	r := newRelease(t)
	r.files["SHA256SUMS"] = []byte(fmt.Sprintf("%064d  other.zip\n", 0))
	refused(t, r, nil, "no checksum")
}

func TestMissingReleaseFilesFail(t *testing.T) {
	r := newRelease(t)
	delete(r.files, r.name)
	refused(t, r, nil, "404")
	r = newRelease(t)
	delete(r.files, "SHA256SUMS")
	refused(t, r, nil, "404")
}

func TestArchiveWithoutTheBinaryIsRefused(t *testing.T) {
	r := newRelease(t)
	r.publish(r.name, archive(t, r.name, map[string][]byte{"elsewhere/LICENSE": []byte("MIT")}))
	refused(t, r, nil, "does not contain")
}

func TestUnsupportedPlatformFails(t *testing.T) {
	r := newRelease(t)
	refused(t, r, []string{"TRIMTEST_TEST_PLATFORM=freebsd/amd64"}, "no prebuilt binary for freebsd/amd64")
	if r.requests != 0 {
		t.Errorf("%d requests", r.requests)
	}
}

// A cache entry that cannot be run is a failure, never a silent success.
func TestBrokenCacheEntryFails(t *testing.T) {
	r, home := newRelease(t), t.TempDir()
	launch(t, home, r.url, nil)
	files := cached(t, home)
	if len(files) != 1 {
		t.Fatalf("cache holds %q", files)
	}
	// A new file: Linux can refuse to open, for writing, a program that has only just run ("text file busy").
	if err := os.Remove(files[0]); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(files[0], nil, 0o755); err != nil {
		t.Fatal(err)
	}
	got := launch(t, home, r.url, nil)
	if got.code == 0 || !strings.Contains(got.stderr, "could not run") {
		t.Fatalf("%+v", got)
	}
}

func repoFile(t *testing.T, path string) string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("..", "..", path))
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
}

// The version decides which release is downloaded. A wrong one is caught here, before there is a tag: the Go module
// proxy keeps a tag's contents for good.
// Where each place that lists the project sends people: the repository, the issues, the site and sponsorship, with
// SupDesk named. The npm, PyPI and pub.dev builders have their own tests for what they generate.
func TestPackageMetadataPointsHome(t *testing.T) {
	repo, issues, site, support := "https://github.com/RabinApps/trimtest", "https://github.com/RabinApps/trimtest/issues", "https://trimtest.dev", "https://trimtest.dev/project/support/"
	need := func(file string, wants ...string) {
		t.Helper()
		text := repoFile(t, file)
		for _, want := range wants {
			if !strings.Contains(text, want) {
				t.Errorf("%s lacks %q", file, want)
			}
		}
	}
	need("Cargo.toml", `repository = "`+repo+`"`, `homepage = "`+site+`"`)
	// Cargo warns that a homepage equal to `documentation` is redundant, so only the homepage is set.
	for _, file := range []string{"Cargo.toml", "crates/trimtest-core/Cargo.toml", "crates/trimtest-graph/Cargo.toml", "crates/trimtest-adapters/Cargo.toml", "crates/trimtest-cli/Cargo.toml"} {
		if strings.Contains(repoFile(t, file), "documentation") {
			t.Errorf("%s sets documentation, which cargo calls redundant with homepage", file)
		}
	}
	need("README.md", site, repo, issues, support, "[SupDesk](https://supdesk.app)")
	need("packaging/winget/RabinApps.trimtest.yaml", "PackageUrl: "+site, "PublisherSupportUrl: "+issues, "DocumentUrl: "+site, "SupDesk (https://supdesk.app)")
	// The first submission to winget-pkgs is what the package page shows; `wingetcreate update` carries these fields
	// forward from the published manifest. The root template documents the same fields.
	need("packaging/winget/first-submission/0.1.1/RabinApps.trimtest.locale.en-US.yaml", "PackageUrl: "+site, "PublisherSupportUrl: "+issues, "DocumentUrl: "+site, "SupDesk (https://supdesk.app)")
	need("cmd/trimtest/main.go", repo, issues, site, support, "SupDesk (https://supdesk.app)")
}

func TestVersionMatchesTheCrate(t *testing.T) {
	m := regexp.MustCompile(`(?m)^version = "([^"]+)"`).FindStringSubmatch(repoFile(t, "Cargo.toml"))
	// A pre-release tag, such as v1.2.3-rc.1, adds its suffix here only.
	if m == nil || (version != m[1] && (strings.Contains(m[1], "-") || !strings.HasPrefix(version, m[1]+"-"))) {
		t.Fatalf("cmd/trimtest says %q, Cargo.toml says %q", version, m)
	}
}

// The tag is the Go release, and the launcher downloads the release its constant names, so the two must be equal.
func TestCheckVersionAcceptsOnlyTheExactTag(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the script runs where the release is made, and in bash")
	}
	script := filepath.Join("..", "..", "packaging", "go", "check-version.sh")
	if out, err := exec.Command("sh", script, "v"+version).CombinedOutput(); err != nil {
		t.Fatalf("v%s refused: %v: %s", version, err, out)
	}
	for _, tag := range []string{"v" + version + "-rc.1", "v99.0.0", ""} {
		if out, err := exec.Command("sh", script, tag).CombinedOutput(); err == nil {
			t.Errorf("%q accepted: %s", tag, out)
		}
	}
}

func TestTargetsAreBuiltByTheReleaseWorkflow(t *testing.T) {
	workflow := repoFile(t, ".github/workflows/release.yml")
	for _, os := range []string{"linux", "darwin", "windows"} {
		for _, arch := range []string{"amd64", "arm64"} {
			triple, ok := target(os, arch)
			if !ok || !strings.Contains(workflow, "target: "+triple+",") {
				t.Errorf("%s/%s: %q is not built", os, arch, triple)
			}
			if os == "linux" && !strings.HasSuffix(triple, "-musl") {
				t.Errorf("%s/%s: %q needs glibc", os, arch, triple)
			}
		}
	}
}
