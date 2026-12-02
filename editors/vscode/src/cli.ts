/** Builds trimtest argument lists and runs the binary with execFile (never a shell). No VS Code imports. */
import { execFile } from 'node:child_process';

export interface CliOptions {
  binary: string;
  root: string;
  baseRef: string;
  tier: string;
}

function scopeArgs(o: CliOptions): string[] {
  const a: string[] = [];
  if (o.baseRef.trim() !== '') a.push('--base', o.baseRef.trim());
  if (o.tier === 'static' || o.tier === 'auto') a.push('--tier', o.tier);
  return a;
}

export const selectArgs = (o: CliOptions): string[] => ['--root', o.root, 'select', '--json', ...scopeArgs(o)];
export const runArgs = (o: CliOptions): string[] => ['--root', o.root, 'run', ...scopeArgs(o)];
export const explainArgs = (o: CliOptions, test: string): string[] => ['--root', o.root, 'explain', '--', test];

export interface ExecResult {
  /** Process exit code; null when it could not be started or was killed by a signal. */
  code: number | null;
  stdout: string;
  stderr: string;
  /** Set when the binary could not be started (e.g. ENOENT). */
  spawnError?: NodeJS.ErrnoException;
}

export function exec(binary: string, args: string[], cwd: string, timeoutMs = 0): Promise<ExecResult> {
  return new Promise((resolve) => {
    execFile(binary, args, { cwd, maxBuffer: 64 * 1024 * 1024, timeout: timeoutMs }, (err, stdout, stderr) => {
      if (!err) return resolve({ code: 0, stdout, stderr });
      const e = err as NodeJS.ErrnoException & { code?: number | string };
      if (typeof e.code === 'number') return resolve({ code: e.code, stdout, stderr });
      resolve({ code: null, stdout, stderr, spawnError: e });
    });
  });
}

/** Exit code 3: selection is uncertain (see reference/exit-codes). */
export const UNCERTAIN_EXIT = 3;

function firstLine(s: string): string {
  return s.trim().split('\n')[0] ?? '';
}

/** Human message for a result that is not usable, or null when the exit code (0, 1, 3) means "ran fine". */
export function describeFailure(r: ExecResult, binary: string): string | null {
  if (r.spawnError) {
    if (r.spawnError.code === 'ENOENT') {
      return `trimtest binary not found ("${binary}"). Install trimtest or set trimtest.binaryPath.`;
    }
    return `Could not run trimtest: ${r.spawnError.message}`;
  }
  if (r.code === 2) {
    return `trimtest failed: ${firstLine(r.stderr) || 'see the trimtest output channel'}. Try "trimtest check".`;
  }
  return null;
}
