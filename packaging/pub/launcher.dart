// The `trimtest` command of the pub.dev package: downloads the prebuilt binary of this version from the GitHub release
// on first use, checks it against the SHA-256 built into the package, caches it, and runs it. It must never exit 0
// without having run it. `build.mjs` copies this file to `bin/trimtest.dart` and writes `lib/src/release.dart`.
import 'dart:ffi' show Abi;
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:trimtest/src/release.dart';

final _targets = {
  Abi.macosArm64: 'aarch64-apple-darwin',
  Abi.macosX64: 'x86_64-apple-darwin',
  // The static builds, which run on any distribution.
  Abi.linuxArm64: 'aarch64-unknown-linux-musl',
  Abi.linuxX64: 'x86_64-unknown-linux-musl',
  Abi.windowsArm64: 'aarch64-pc-windows-msvc',
  Abi.windowsX64: 'x86_64-pc-windows-msvc',
};

class _Failure implements Exception {
  _Failure(this.message);
  final String message;
  @override
  String toString() => message;
}

Future<void> main(List<String> args) async {
  // Dart ends with 0 when nothing is left to wait for, whatever was left undone.
  exitCode = 1;
  try {
    await _run(await _binary(), args);
  } catch (error) {
    stderr.writeln('trimtest: $error');
    exit(1);
  }
}

/// The path of the cached binary, downloading it first when needed.
Future<String> _binary() async {
  final target = _targets[Abi.current()];
  final hash = archives[target];
  if (target == null || hash == null) {
    throw _Failure('no prebuilt binary for ${Abi.current()}: see https://trimtest.dev/start/install/');
  }
  final exe = Platform.isWindows ? 'trimtest.exe' : 'trimtest';
  // The hash is part of the path, so a binary is only ever reused for the archive it came from.
  final entry = Directory('${_cacheRoot().path}/$version-$target-${hash.substring(0, 16)}');
  final binary = File('${entry.path}/$exe');
  final check = File('${binary.path}.check');
  if (check.existsSync() && binary.existsSync() && check.readAsStringSync() == _fingerprint(binary)) {
    return binary.path;
  }

  entry.createSync(recursive: true);
  _removeStaleDownloads(entry);
  // Work next to the destination, so the finished binary appears there in one rename.
  final work = entry.createTempSync('.download-');
  try {
    final name = 'trimtest-$target';
    final archive = '$name.${Platform.isWindows ? 'zip' : 'tar.gz'}';
    final base =
        Platform.environment['TRIMTEST_BASE_URL'] ??
        'https://github.com/RabinApps/trimtest/releases/download/v$version';
    final url = '${base.replaceFirst(RegExp(r'/+$'), '')}/$archive';
    final file = File('${work.path}/$archive');
    await _download(url, file);
    final got = (await sha256.bind(file.openRead()).first).toString();
    if (got != hash) throw _Failure('checksum mismatch for $url: expected $hash, got $got');

    // The system `tar`. On Windows it is bsdtar, which reads zip files; a `tar` found on PATH there may not.
    final tar = Platform.isWindows ? '${Platform.environment['SystemRoot']}\\System32\\tar.exe' : 'tar';
    // Relative names: GNU tar takes a `:` in the archive path for a remote host.
    // `o`: as root, GNU tar would restore the archive's owner, and fail where root may not `chown`.
    final unpacked = await Process.run(tar, [
      Platform.isWindows ? '-xf' : '-xzof',
      archive,
    ], workingDirectory: work.path);
    if (unpacked.exitCode != 0) throw _Failure('could not unpack $archive: ${'${unpacked.stderr}'.trim()}');
    final unpackedBinary = File('${work.path}/$name/$exe');
    final fingerprint = _fingerprint(unpackedBinary);
    // Another run may have got there first and, on Windows, be running it already.
    _place(unpackedBinary, binary.path, () => binary.existsSync() && _fingerprint(binary) == fingerprint);
    // Written after the binary is in place: a run that stops in between leaves an entry that is downloaded again.
    final written = File('${work.path}/check')..writeAsStringSync(fingerprint, flush: true);
    _place(written, check.path, check.existsSync);
  } finally {
    try {
      work.deleteSync(recursive: true);
    } on FileSystemException {
      // Left behind (a scanner may be holding a file open on Windows); it does not stop the run.
    }
  }
  return binary.path;
}

/// Renames [from] to [to], unless [taken] says another run already put the right file there. A rename can fail for
/// a moment, mostly on Windows, where a file that was just deleted or written stays busy while a scanner looks at it,
/// so it is tried again for a few seconds before the failure is reported.
void _place(File from, String to, bool Function() taken) {
  const attempts = 50;
  for (var attempt = 1; ; attempt++) {
    try {
      from.renameSync(to);
      return;
    } on FileSystemException {
      // Reading what is there can fail too, while a scanner holds it: that is one more reason to wait.
      var there = false;
      try {
        there = taken();
      } on FileSystemException {
        // Tried again below.
      }
      if (there) return;
      if (attempt == attempts) rethrow;
      sleep(const Duration(milliseconds: 100));
    }
  }
}

/// A checksum of an unpacked binary, compared on every run to tell that the cached one is still the one unpacked. A
/// crash or a damaged cache can change it, and Linux runs an empty file as a shell script, which succeeds. It guards
/// against accidents only (whoever can write the binary can write the checksum too), so it is not SHA-256, which takes
/// several times as long. Every step is reversible, so a change within any one 8-byte word changes the result.
String _fingerprint(File file) {
  final bytes = file.readAsBytesSync();
  final words = bytes.buffer.asUint64List(0, bytes.length ~/ 8);
  var sum = bytes.length;
  // Indexed loops: a closure or an iterator here doubles the time.
  for (var i = 0; i < words.length; i++) {
    sum = (sum ^ words[i]) * 0x100000001b3;
    sum ^= sum >>> 29;
  }
  for (var i = words.length * 8; i < bytes.length; i++) {
    sum = (sum ^ bytes[i]) * 0x100000001b3;
  }
  return '$sum';
}

/// Removes what downloads that were killed left in `entry`. Recent ones may be another run's, still going.
void _removeStaleDownloads(Directory entry) {
  try {
    final old = DateTime.now().subtract(const Duration(days: 1));
    for (final directory in entry.listSync().whereType<Directory>()) {
      final name = directory.uri.pathSegments.lastWhere((segment) => segment.isNotEmpty);
      if (name.startsWith('.download-') && directory.statSync().modified.isBefore(old)) {
        directory.deleteSync(recursive: true);
      }
    }
  } on FileSystemException {
    // Another run removed it first; tidying up does not stop this one.
  }
}

Directory _cacheRoot() {
  String? env(String name) {
    final value = Platform.environment[name];
    return value == null || value.isEmpty ? null : value;
  }

  final chosen = env('TRIMTEST_CACHE_DIR');
  if (chosen != null) return Directory(chosen).absolute;
  final home = env('HOME');
  final String? caches;
  if (Platform.isWindows) {
    caches = env('LOCALAPPDATA');
  } else if (Platform.isMacOS) {
    caches = home == null ? null : '$home/Library/Caches';
  } else {
    caches = env('XDG_CACHE_HOME') ?? (home == null ? null : '$home/.cache');
  }
  if (caches == null) throw _Failure('no cache directory: set TRIMTEST_CACHE_DIR');
  return Directory('$caches/trimtest/pub').absolute;
}

Future<void> _download(String url, File to) async {
  final client = HttpClient()
    ..connectionTimeout = const Duration(seconds: 30)
    // The checksum is of the bytes as released.
    ..autoUncompress = false;
  try {
    final request = await client.getUrl(Uri.parse(url));
    final response = await request.close().timeout(const Duration(seconds: 60));
    if (response.statusCode != 200) throw _Failure('HTTP ${response.statusCode}');
    await response.timeout(const Duration(seconds: 60)).pipe(to.openWrite());
  } catch (error) {
    throw _Failure('could not download $url: $error');
  } finally {
    client.close(force: true);
  }
}

/// The signals this process can end itself with, by number.
const _deadly = {1: ProcessSignal.sighup, 2: ProcessSignal.sigint, 9: ProcessSignal.sigkill, 15: ProcessSignal.sigterm};

/// Whether SIGHUP was ignored when this process started, as under `nohup`. Listening for it would hand the binary
/// the default action instead, so it must be left alone then. A child inherits an ignored signal, so ask one.
Future<bool> _hupIgnored() async {
  try {
    return (await Process.run('/bin/sh', ['-c', r'kill -HUP $$'])).exitCode == 0;
  } on ProcessException {
    return false;
  }
}

Future<Never> _run(String binary, List<String> args) async {
  // Stay alive until the binary has finished, and pass on a signal sent to this process alone, so that it acts as it
  // would have on the binary run directly: it kills the runners it started, and `verify` restores the files it
  // mutated. On Windows the console delivers Ctrl-C to the binary too, and `kill` would end it without letting it
  // clean up, so the signal is only ignored there.
  Process? child;
  // Listening starts before the binary does, so a signal that arrives in between is held for it.
  final early = <ProcessSignal>[];
  final subscriptions = [
    for (final signal in [
      ProcessSignal.sigint,
      if (Platform.isWindows || !await _hupIgnored()) ProcessSignal.sighup,
      if (!Platform.isWindows) ProcessSignal.sigterm,
    ])
      signal.watch().listen((_) {
        if (Platform.isWindows) return;
        final running = child;
        running == null ? early.add(signal) : running.kill(signal);
      }),
  ];

  final Process started;
  try {
    started = await Process.start(binary, args, mode: ProcessStartMode.inheritStdio);
  } on ProcessException catch (error) {
    throw _Failure('could not run $binary: ${error.message}');
  }
  child = started;
  early.forEach(started.kill);
  final code = await started.exitCode;

  for (final subscription in subscriptions) {
    await subscription.cancel();
  }
  // A negative code is a signal, except on Windows, where exit codes can be negative.
  if (code >= 0 || Platform.isWindows) exit(code);
  // Die the same way the binary did; the exit code is for a signal this process cannot raise on itself.
  final signal = _deadly[-code];
  if (signal != null) {
    Process.killPid(pid, signal);
    await Future<void>.delayed(const Duration(seconds: 1));
  }
  exit(128 - code);
}
