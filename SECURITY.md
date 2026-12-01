# Security policy

## Reporting a vulnerability

Please report privately through GitHub: <https://github.com/RabinApps/trimtest/security/advisories/new>
(Security tab, "Report a vulnerability"). Do not open a public issue. Include the trimtest version, the OS, and
the smallest repository or command that reproduces it. This is a small project: expect an acknowledgement within a
few days, and a fix or a written assessment after that. Only the latest release is supported.

## Threat model

**trimtest runs your project's tests, so running it on a repository executes that repository's code.** It is a
test runner front end, not a sandbox. Anything the project's own test command could do, trimtest does too, with your
user's permissions and environment (including credentials in environment variables).

Concretely, running `trimtest record`, `trimtest run` or a coverage run in a directory executes, from that directory:

- the project's test runner and coverage tools (pytest, Jest, `cargo test`, Gradle, Maven, ...), and any plugin,
  conftest, build script, annotation processor or test setup they load;
- `./gradlew` or `./mvnw` when the project ships a wrapper (trimtest uses the wrapper when one is present; it is a script and jar from the
  repository that downloads and runs a Gradle or Maven distribution);
- whatever command prefix `trimtest.toml` names under `[runner]` (for example `python = "uv run"`): this is a
  command line taken from the repository's own config file and executed as written in front of the runner.

So **do not run trimtest on an untrusted repository or an untrusted pull request** outside an isolated, disposable
environment (a container or VM with no secrets and no network you care about). The same applies to a fork pull
request in CI: this repository's own workflows keep fork pull requests on GitHub-hosted runners for that reason.
`trimtest select`, `--dry-run` and `trimtest init` read files and run `git`, but do not run tests; a recorded map
(`.trimtest/`) from an untrusted source should also not be trusted, because it decides which tests are skipped.

Not a vulnerability in trimtest: the repository's tests, wrappers or `trimtest.toml` running code, as described
above. In scope: trimtest executing something the project did not ask for, path traversal or file writes outside
the project and `.trimtest/`, the installers (`install.sh`, `install.ps1`) accepting a tampered archive, and
anything that makes trimtest select fewer tests than the safety rules in the docs allow without saying so.

## Installers and releases

`install.sh` and `install.ps1` verify the SHA-256 of the downloaded archive against the one published with the
release and refuse a mismatch. Release binaries are built by the `release` workflow on GitHub-hosted runners.
