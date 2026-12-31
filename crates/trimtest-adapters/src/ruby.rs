//! Ruby: RSpec and Minitest (and Test::Unit through `rake test`). Static tier only, in the zig.rs style.
//!
//! Edges come from `require_relative`, `require` (matched against every path suffix of the project's
//! files, which over-approximates `$LOAD_PATH`) and RSpec shared example names. Anything the graph cannot
//! see (`load`, `autoload`, `Dir[...]` loaders, interpolated or computed `require`, `eval`, `const_get`,
//! Zeitwerk) becomes the `@all` edge: the file then depends on every non-test file of the project, so a
//! change anywhere selects what uses it. Rails apps autoload constants without any `require`, so every
//! test there depends on every non-test file (`@autoload`).
use crate::pathdeps;
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index};

pub struct Ruby {
    pub root: String,
    pub rspec: bool,
    pub minitest: bool,
    /// `config/application.rb` exists: constants autoload, so tests cannot be traced file by file.
    pub rails: bool,
    pub has_rakefile: bool,
    /// Command prefix (`bundle exec`, or the `[runner]` config).
    pub prefix: Vec<String>,
    /// `--require x` entries of `.rspec` (loaded into every spec without a `require`).
    pub implicit: Vec<String>,
}

const HELPERS: &[&str] = &["spec_helper.rb", "rails_helper.rb", "test_helper.rb"];

fn skipped(rel: &str) -> bool {
    rel.split('/').any(|c| c == ".bundle") || rel.starts_with("vendor/bundle/") || rel.contains("/vendor/bundle/")
}

/// Path-only test rule: `*_spec.rb`, and `*_test.rb` / `test_*.rb` inside a `test`/`tests`/`spec` directory.
pub fn is_test_path(rel: &str) -> bool {
    let n = file_name(rel);
    if !n.ends_with(".rb") || HELPERS.contains(&n) {
        return false;
    }
    if n.ends_with("_spec.rb") {
        return true;
    }
    let in_test_dir = parent(rel).split('/').any(|c| matches!(c, "test" | "tests" | "spec"));
    (n.ends_with("_test.rb") || n.starts_with("test_")) && in_test_dir
}

/// Detect a Ruby project in `dir` (a directory holding a marker); `None` when it is not one.
pub fn detect(root: &Path, dir: &str, names: &[String], markers: &std::collections::BTreeMap<String, Vec<String>>, cfg: &trimtest_core::config::Config) -> Option<Ruby> {
    let has = |n: &str| names.iter().any(|x| x == n);
    let gemspecs: Vec<&String> = names.iter().filter(|n| n.ends_with(".gemspec")).collect();
    if !(has("Gemfile") || has("gems.rb") || has(".rspec") || !gemspecs.is_empty()) {
        return None;
    }
    let mut text = String::new();
    for n in ["Gemfile", "gems.rb", "Rakefile", "rakefile"].iter().map(|s| s.to_string()).chain(gemspecs.iter().map(|s| s.to_string())) {
        if has(&n) {
            text.push_str(&crate::read(root, dir, &n));
            text.push('\n');
        }
    }
    let dir_has = |sub: &str| markers.get(&join(dir, sub)).is_some_and(|v| !v.is_empty());
    let rspec = has(".rspec") || text.contains("rspec") || dir_has("spec");
    let minitest = text.contains("minitest") || text.contains("test-unit") || text.contains("TestTask") || !rspec || dir_has("test");
    // Autoloading frameworks at any depth: an engine's dummy app (`spec/dummy/config/application.rb`), Hanami's
    // `config/app.rb`, and Zeitwerk or dry-system named in the Gemfile or gemspec.
    let low = text.to_ascii_lowercase();
    let rails = markers.iter().any(|(d, v)| under_root(dir, d) && (d == "config" || d.ends_with("/config")) && v.iter().any(|n| n == "application.rb" || n == "app.rb"))
        || ["zeitwerk", "hanami", "dry-system", "dry-rails"].iter().any(|k| low.contains(k));
    let mut prefix = crate::runner_prefix(cfg, &["ruby", "rspec", "minitest"], root, dir, &[]);
    if prefix.is_empty() && has("Gemfile.lock") {
        prefix = vec!["bundle".into(), "exec".into()];
    }
    Some(Ruby { root: dir.to_string(), rspec, minitest, rails, has_rakefile: has("Rakefile") || has("rakefile"), prefix, implicit: rspec_requires(&crate::read(root, dir, ".rspec")) })
}

/// `--require spec_helper` / `-r ./support/x` entries of an `.rspec` file.
pub fn rspec_requires(rc: &str) -> Vec<String> {
    let mut out = Vec::new();
    for l in rc.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        let mut i = 0;
        while i < t.len() {
            if t[i].len() > 2 && t[i].starts_with("-r") && !t[i].starts_with("--") {
                // `-rspec_helper`: the value is attached to the flag.
                out.push(t[i][2..].trim_start_matches("./").trim_end_matches(".rb").to_string());
            } else if matches!(t[i], "--require" | "-r") && i + 1 < t.len() {
                out.push(t[i + 1].trim_start_matches("./").trim_end_matches(".rb").to_string());
                i += 1;
            } else if let Some(v) = t[i].strip_prefix("--require=") {
                out.push(v.trim_start_matches("./").trim_end_matches(".rb").to_string());
            }
            i += 1;
        }
    }
    out
}

/// Fingerprint: whole-line comments, blank lines, `=begin/=end` blocks and indentation are dropped.
/// Strings, heredoc bodies and `__END__` data stay verbatim, and so do magic comments (`frozen_string_literal`).
/// Trailing comments and inner whitespace are only touched on lines with no `/`, `%`, `?` or backtick, where a
/// regex, percent literal or character literal cannot hide a `#`.
pub fn fp_ruby(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut quote: Option<char> = None;
    let mut block = false;
    let mut data = false;
    static HD: OnceLock<Regex> = OnceLock::new();
    let hd = HD.get_or_init(|| Regex::new(r#"<<([~-]?)(?:([A-Za-z_]\w*)|"([^"\n]+)"|'([^'\n]+)'|`([^`\n]+)`)"#).unwrap());
    for line in src.lines() {
        if data {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if let Some((term, loose)) = heredocs.first() {
            let end = if *loose { line.trim() == term } else { line == term };
            out.push_str(line);
            out.push('\n');
            if end {
                heredocs.remove(0);
            }
            continue;
        }
        if block {
            block = !line.starts_with("=end");
            continue;
        }
        if let Some(q) = quote {
            quote = scan_quote(line, Some(q)).0;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if line.starts_with("=begin") {
            block = true;
            continue;
        }
        if line == "__END__" {
            data = true;
            out.push_str("__END__\n");
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('#') {
            let low = t.to_ascii_lowercase();
            if t.starts_with("#!") || ["frozen_string_literal", "encoding", "coding:", "-*-", "warn_indent", "shareable_constant_value"].iter().any(|k| low.contains(k)) {
                out.push_str(t);
                out.push('\n');
            }
            continue;
        }
        let (q, code_end) = scan_quote(t, None);
        quote = q;
        let hazard = t.contains(['/', '%', '?', '`']);
        let mut piece: String = t.to_string();
        if !hazard && quote.is_none() {
            // Trailing comment: only a `#` outside quotes that follows whitespace.
            if let Some(e) = code_end {
                piece = t[..e].trim_end().to_string();
            }
            piece = collapse_ws(&piece);
        }
        if quote.is_none() {
            for c in hd.captures_iter(&piece) {
                let id = c.get(2).or(c.get(3)).or(c.get(4)).or(c.get(5)).map(|m| m.as_str().to_string()).unwrap_or_default();
                heredocs.push((id, !c[1].is_empty()));
            }
        }
        out.push_str(&piece);
        out.push('\n');
    }
    hash_str(&out)
}

/// Track `'`/`"` string state across a line. Returns the state at the end of the line and, when the line ends in
/// normal state with a comment, the byte offset where that comment starts (`#` after whitespace).
fn scan_quote(line: &str, mut q: Option<char>) -> (Option<char>, Option<usize>) {
    let b: Vec<(usize, char)> = line.char_indices().collect();
    let mut i = 0;
    let mut comment = None;
    while i < b.len() {
        let (pos, c) = b[i];
        match q {
            Some(open) => {
                if c == '\\' {
                    i += 1;
                } else if c == open {
                    q = None;
                }
            }
            None => {
                if c == '\'' || c == '"' {
                    q = Some(c);
                } else if c == '#' && (i == 0 || b[i - 1].1.is_whitespace()) {
                    comment = Some(pos);
                    break;
                }
            }
        }
        i += 1;
    }
    (q, comment)
}

fn collapse_ws(s: &str) -> String {
    // Only called on lines without quotes-in-doubt hazards; quoted text keeps its spacing.
    let mut out = String::with_capacity(s.len());
    let mut q: Option<char> = None;
    let mut prev_space = false;
    let mut esc = false;
    for c in s.chars() {
        if let Some(open) = q {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == open {
                q = None;
            }
            continue;
        }
        if c == '\'' || c == '"' {
            q = Some(c);
            prev_space = false;
            out.push(c);
        } else if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            prev_space = false;
            out.push(c);
        }
    }
    out
}

/// Classify the argument of a `require*`: `Some(name)` when it is one plain string literal.
fn literal_arg(arg: &str) -> Option<String> {
    let a = arg.trim_start();
    let q = a.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let rest = &a[1..];
    let end = rest.find(q)?;
    let name = &rest[..end];
    if q == '"' && name.contains("#{") || name.contains('\\') {
        return None;
    }
    let tail = rest[end + 1..].trim_start();
    let ok = tail.is_empty()
        || tail.starts_with(')')
        || tail.starts_with('#')
        || tail.starts_with('}')
        || ["if ", "unless ", "rescue", "end", "or ", "and ", "||", "&&"].iter().any(|k| tail.starts_with(k));
    ok.then(|| name.to_string())
}

fn extract_ruby(rel: &str, src: &str) -> Extracted {
    static REQ: OnceLock<Regex> = OnceLock::new();
    static LOAD: OnceLock<Regex> = OnceLock::new();
    static DYN: OnceLock<Regex> = OnceLock::new();
    static PROV: OnceLock<Regex> = OnceLock::new();
    static USE: OnceLock<Regex> = OnceLock::new();
    let req = re(&REQ, r"(?:^|[\s;({=,|&!])(require_relative|require_dependency|require_or_load|require)\b[ \t]*\(?[ \t]*([^\n;]*)");
    let load = re(
        &LOAD,
        r"(?:^|;)[ \t]*(?:Kernel\.|Object\.)?(?:load|autoload)\b[ \t]*[(\s:]|\b(?:Kernel|Object|Module)\.(?:load|require|require_relative|autoload)\b|:(?:require|require_relative|require_dependency|load|autoload)\b",
    );
    let dynamic = re(
        &DYN,
        r"Dir\s*(?:\[|\.glob|\.entries|\.children|\.each_child|\.foreach)|\.glob\s*\(|\bFileList\b|\beval\b|\b(?:instance|class|module)_eval\b[ \t]*\(?[ \t]*[\x22'<%]|\bconst_get\b|\bconstantize\b|\bZeitwerk\b|ActiveSupport::Dependencies|\bautoload_paths\b",
    );
    let prov = re(&PROV, r#"\b(?:shared_examples_for|shared_examples|shared_context)\b[ \t]*\(?[ \t]*(?:(['"])([^'"]*)['"]|:(\w+))"#);
    let usage = re(&USE, r#"\b(?:it_behaves_like|it_should_behave_like|include_examples|include_context|behaves_like)\b[ \t]*\(?[ \t]*(?:(['"])([^'"]*)['"]|:(\w+)|([^\s'":)]))"#);
    let mut imports: BTreeSet<String> = BTreeSet::new();
    let mut provides: BTreeSet<String> = BTreeSet::new();
    let mut dyn_found = false;
    for line in src.lines() {
        let t = line.trim_start();
        if t.starts_with('#') || t.is_empty() {
            continue;
        }
        for c in req.captures_iter(line) {
            let name = c.get(1).unwrap();
            if line[..name.start()].trim_end().ends_with("def") {
                continue;
            }
            match literal_arg(&c[2]) {
                Some(l) => {
                    imports.insert(format!("{}:{}", if &c[1] == "require_relative" { "rel" } else { "req" }, l));
                }
                None => dyn_found = true,
            }
        }
        if (load.is_match(line) && !t.starts_with("def ")) || dynamic.is_match(line) {
            dyn_found = true;
        }
        for c in prov.captures_iter(line) {
            provides.insert(format!("shared:{}", c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or("")));
        }
        for c in usage.captures_iter(line) {
            match c.get(2).or(c.get(3)) {
                Some(n) if !n.as_str().contains("#{") => {
                    imports.insert(format!("shared:{}", n.as_str()));
                }
                _ => dyn_found = true,
            }
        }
    }
    let test = is_test_path(rel);
    if dyn_found {
        imports.insert("@all".into());
    }
    if test {
        // Autoloaded constants (Rails) are invisible here; resolved only in a Rails project.
        imports.insert("@autoload".into());
    }
    // Every path suffix is a name `require` can reach this file by.
    let stem_path = rel.strip_suffix(".rb").or_else(|| rel.strip_suffix(".rake")).unwrap_or(rel);
    let segs: Vec<&str> = stem_path.split('/').collect();
    for i in 0..segs.len() {
        provides.insert(format!("req:{}", segs[i..].join("/")));
    }
    Extracted { imports: imports.into_iter().collect(), provides: provides.into_iter().collect(), is_test: test, reads: vec![] }
}

fn non_test(idx: &Index) -> Vec<String> {
    idx.files.iter().filter(|f| !is_test_path(f)).cloned().collect()
}

/// Loaded into every Ruby process of a measured run (through `RUBYOPT`). Ruby's own `Coverage` is what
/// simplecov wraps; using it directly needs no gem and cannot clash with a project's `.simplecov` filters.
/// Each process dumps the lines that ran, one `path<TAB>lines` row per loaded file, to `cov-<pid>.tsv`.
/// A `fork` leaves a `child-<pid>` note so a child that never reports (`exit!`) is noticed; anything else
/// that starts another program leaves `spawned`: coverage cannot see inside it.
const COVERAGE_HOOK: &str = r##"require 'coverage'
TRIMTEST_DIR = ENV['TRIMTEST_RB_DIR']
if TRIMTEST_DIR && !TRIMTEST_DIR.empty?
  if Coverage.respond_to?(:running?) && Coverage.running?
    File.write(File.join(TRIMTEST_DIR, 'conflict'), '') rescue nil
  else
    Coverage.start(lines: true)
    at_exit do
      begin
        res = Coverage.result
        File.open(File.join(TRIMTEST_DIR, "cov-#{Process.pid}.tsv"), 'w') do |f|
          res.each do |path, d|
            lines = d.is_a?(Hash) ? (d[:lines] || []) : d
            hit = []
            lines.each_with_index { |c, i| hit << (i + 1) if c && c > 0 }
            f.puts "#{path}\t#{hit.join(',')}"
          end
        end
      rescue StandardError
        nil
      end
    end
    mark = lambda do |kind, pid|
      begin
        File.write(File.join(TRIMTEST_DIR, kind == :fork ? "child-#{pid}" : 'spawned'), '')
      rescue StandardError
        nil
      end
    end
    forker = lambda do |priv|
      Module.new do
        define_method(:fork) do |*a, &b|
          pid = super(*a, &b)
          mark.call(:fork, pid) if pid.is_a?(Integer)
          pid
        end
        private :fork if priv
      end
    end
    spawner = lambda do |names, priv|
      Module.new do
        names.each do |n|
          define_method(n) do |*a, &b|
            mark.call(:spawn, nil)
            super(*a, &b)
          end
          private n if priv
        end
      end
    end
    Object.prepend(forker.call(true))
    Process.singleton_class.prepend(forker.call(false))
    Object.prepend(spawner.call(%i[system spawn exec `], true))
    Process.singleton_class.prepend(spawner.call(%i[spawn exec], false))
    IO.singleton_class.prepend(spawner.call(%i[popen], false))
    Kernel.singleton_class.prepend(spawner.call(%i[system spawn exec `], false))
    Kernel.singleton_class.prepend(forker.call(false))
    # Ruby 3.1+ forks through Process._fork (Kernel#fork, Process.fork and `IO.popen('-')` all end there).
    Process.singleton_class.prepend(Module.new do
      define_method(:_fork) do |*a, &b|
        pid = super(*a, &b)
        mark.call(:fork, pid) if pid.is_a?(Integer) && pid > 0
        pid
      end
    end)
  end
end
"##;

fn arg_ok(f: &str) -> bool {
    // A leading `-` is neutralised by the `./` prefix added when building the command.
    !f.contains([':', '[', ']', '*', '?', '{', '}'])
}

impl Ruby {
    fn bin(&self, tail: &[&str], args: Vec<String>) -> Command {
        let mut argv = self.prefix.clone();
        argv.extend(tail.iter().map(|s| s.to_string()));
        argv.extend(args);
        Command { cwd: self.root.clone(), argv }
    }
    fn minitest_cmd(&self, files: Option<Vec<String>>) -> Command {
        match files {
            None if self.has_rakefile => self.bin(&["rake", "test"], vec![]),
            None => self.bin(&["ruby", "-Itest", "-Ilib", "-e", "Dir['test/**/{*_test,test_*}.rb'].sort.each { |f| require File.expand_path(f) }"], vec![]),
            Some(f) => {
                let mut args = vec!["--".to_string()];
                args.extend(f.iter().map(|p| crate::util::safe_arg(p)));
                self.bin(&["ruby", "-Itest", "-Ilib", "-Ispec", "-e", "fs = ARGV.dup; ARGV.clear; fs.each { |f| require File.expand_path(f) }"], args)
            }
        }
    }
}

impl Adapter for Ruby {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "ruby".into()
        } else {
            format!("ruby@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "rb" | "rake") && under_root(&self.root, rel) && !skipped(rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_ruby(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        extract_ruby(rel, src)
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let Some((kind, v)) = spec.split_once(':').or(spec.starts_with('@').then_some((spec, ""))) else { return vec![] };
        match kind {
            "@all" => non_test(idx),
            "@autoload" if self.rails => non_test(idx),
            "@autoload" => vec![],
            "shared" => idx.provided(spec),
            "rel" => {
                let Some(p) = normalize(&join(parent(from), v)) else { return vec![] };
                let cand = if p.ends_with(".rb") { p } else { format!("{p}.rb") };
                if idx.has(&cand) {
                    vec![cand]
                } else {
                    vec![]
                }
            }
            "req" => {
                if v.starts_with("./") || v.starts_with("../") {
                    // cwd-relative: the project root.
                    let Some(p) = normalize(&join(&self.root, v)) else { return vec![] };
                    let cand = if p.ends_with(".rb") { p } else { format!("{p}.rb") };
                    return if idx.has(&cand) { vec![cand] } else { vec![] };
                }
                if v.starts_with('/') {
                    return vec![];
                }
                idx.provided(&format!("req:{}", v.strip_suffix(".rb").unwrap_or(v)))
            }
            _ => vec![],
        }
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        // Bundler reads only this project's Gemfile, never one of a gem it lists.
        pathdeps::bundler(repo, &self.root)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t: Vec<String> = [
            "Gemfile",
            "Gemfile.lock",
            "gems.rb",
            "gems.locked",
            "*.gemspec",
            ".rspec",
            ".rspec-local",
            ".rspec_parallel",
            "Rakefile",
            "rakefile",
            ".ruby-version",
            ".tool-versions",
            ".simplecov",
            ".bundle/config",
            "spec.opts",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if self.rails {
            // Loaded by the framework, not by a `require` a test makes.
            for d in ["config", "db", "app/views", "app/assets", "app/javascript", "test/fixtures", "spec/fixtures"] {
                t.push(format!("{}/**", join(&self.root, d)));
            }
        }
        t
    }
    fn scope_dir(&self, rel: &str) -> Option<String> {
        // Only files `.rspec` loads into every spec; a helper a spec requires is an ordinary edge.
        let stem = rel.strip_suffix(".rb")?;
        let rel_in = strip_root(&self.root, stem);
        self.implicit.iter().any(|i| rel_in == i || rel_in.ends_with(&format!("/{i}"))).then(|| self.root.clone())
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut cmds = Vec::new();
        let rel = rel_args(&self.root, tests);
        let (specs, others): (Vec<String>, Vec<String>) = rel.into_iter().partition(|t| self.rspec && t.ends_with("_spec.rb"));
        if all {
            if self.rspec {
                cmds.push(self.bin(&["rspec"], vec![]));
            }
            if self.minitest {
                cmds.push(self.minitest_cmd(None));
            }
            return cmds;
        }
        if !specs.is_empty() {
            // `path:12` and `[1:2]` mean something to rspec: never pass such a name, run the suite instead.
            let args = if specs.iter().all(|s| arg_ok(s)) { specs.iter().map(|s| format!("./{s}")).collect() } else { vec![] };
            cmds.push(self.bin(&["rspec"], args));
        }
        if !others.is_empty() {
            cmds.push(self.minitest_cmd(Some(others)));
        }
        cmds
    }

    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        re(&RE, r#"(?:\bsystem|\bspawn|\bexec|\bfork|popen)\s*\(|(?:\bsystem|\bspawn|\bexec)\s+["'%]|\bfork\s+(?:do|\{)|\bOpen3\b|\bPTY\b|%x[\{\(\[]|`[^`\n]*`|\bparallelize\b"#).is_match(src)
    }
    fn records_test_file(&self) -> bool {
        true
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        crate::util::tool_output(&["ruby", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let proj = abs_root.join(&self.root);
        // simplecov/Coverage already driven by the project would fight the measurement: stay on the static graph.
        let mentions = |f: &str| std::fs::read_to_string(proj.join(f)).map(|t| t.contains("simplecov") || t.contains("Coverage.start")).unwrap_or(false);
        if [".simplecov", "Gemfile", "Gemfile.lock", "gems.rb", "gems.locked", ".rspec", "spec/spec_helper.rb", "spec/rails_helper.rb", "test/test_helper.rb", "spec/support/simplecov.rb"]
            .iter()
            .any(|f| mentions(f))
        {
            return None;
        }
        // RUBYOPT is split on spaces: a scratch path with one cannot be loaded that way.
        let hook = scratch.join("trimtest_cov.rb");
        if hook.to_string_lossy().contains(char::is_whitespace) || std::fs::write(&hook, COVERAGE_HOOK).is_err() {
            return None;
        }
        // A spec rspec cannot take by path runs the whole suite (see `run_commands`): that is not this test's measurement.
        if test.ends_with("_spec.rb") && !arg_ok(strip_root(&self.root, test)) {
            return None;
        }
        let dir = scratch.join("rb");
        let rubyopt = match std::env::var("RUBYOPT") {
            Ok(o) if !o.trim().is_empty() => format!("{o} -r{}", hook.display()),
            _ => format!("-r{}", hook.display()),
        };
        let env = vec![("RUBYOPT".to_string(), rubyopt), ("TRIMTEST_RB_DIR".to_string(), dir.to_string_lossy().to_string())];
        let steps = self.run_commands(&[test.to_string()], false).into_iter().map(|c| (c, env.clone())).collect();
        let (d1, d2, root) = (dir.clone(), dir, abs_root.to_path_buf());
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
            }),
            steps,
            parse: Box::new(move || {
                let mut cov = Covered::default();
                let outs = crate::cov::hook_outputs(&d2, "cov-", ".tsv");
                let children = crate::cov::hook_outputs(&d2, "child-", "");
                // No report (the process was killed, a hook was bypassed), a forked child that never reported,
                // another program started, or someone else already measuring: the run is not traceable.
                if outs.is_empty() || d2.join("spawned").exists() || d2.join("conflict").exists() || children.iter().any(|(c, _)| !outs.iter().any(|(p, _)| p == c)) {
                    cov.unmapped = true;
                    return Ok(cov);
                }
                for (_, text) in &outs {
                    for path in crate::cov::ruby_coverage_tsv(text).into_keys() {
                        if let Some(rel) = crate::cov::to_repo_rel(&root, &root, &path) {
                            if !skipped(&rel) {
                                cov.files.insert(rel);
                            }
                        }
                    }
                }
                // Coverage only sees Ruby source: templates, fixtures, config and data files a test reads never show.
                cov.opaque = (*crate::cov::untraceable_files(&root, "ruby", &["rb", "rake"], &|_, _| false)).clone();
                Ok(cov)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ruby(rails: bool) -> Ruby {
        Ruby { root: String::new(), rspec: true, minitest: true, rails, has_rakefile: true, prefix: vec![], implicit: vec![] }
    }

    fn idx(files: &[&str]) -> Index {
        let r = ruby(false);
        let mut i = Index::default();
        for f in files {
            i.files.insert(f.to_string());
            for p in r.extract(f, "").provides {
                i.provides.entry(p).or_default().push(f.to_string());
            }
        }
        i
    }

    #[test]
    fn extract_marks_test_files_and_imports() {
        let r = ruby(false);
        let e = r.extract("spec/a_spec.rb", "require 'spec_helper'\nrequire_relative '../lib/a'\nRSpec.describe A do\nend\n");
        assert!(e.is_test);
        assert!(e.imports.contains(&"req:spec_helper".to_string()) && e.imports.contains(&"rel:../lib/a".to_string()), "{:?}", e.imports);
        assert!(!r.extract("spec/spec_helper.rb", "").is_test);
        assert!(!r.extract("lib/a.rb", "").is_test);
        assert!(r.extract("test/a_test.rb", "").is_test);
        assert!(r.extract("test/test_a.rb", "").is_test);
        assert!(!r.extract("test/test_helper.rb", "").is_test);
        assert!(!r.extract("lib/test_utils.rb", "").is_test, "test_* outside a test dir is not a test");
    }

    #[test]
    fn resolve_hits_gem_misses_and_suffixes() {
        let r = ruby(false);
        let i = idx(&["lib/foo/bar.rb", "lib/foo.rb", "spec/spec_helper.rb", "spec/a_spec.rb"]);
        assert_eq!(r.resolve("spec/a_spec.rb", "rel:../lib/foo", &i), vec!["lib/foo.rb"]);
        assert_eq!(r.resolve("spec/a_spec.rb", "req:foo/bar", &i), vec!["lib/foo/bar.rb"]);
        assert_eq!(r.resolve("spec/a_spec.rb", "req:spec_helper", &i), vec!["spec/spec_helper.rb"]);
        assert_eq!(r.resolve("spec/a_spec.rb", "req:json", &i), Vec::<String>::new(), "a gem is not a project file");
        assert_eq!(r.resolve("spec/a_spec.rb", "rel:../lib/missing", &i), Vec::<String>::new());
    }

    #[test]
    fn dynamic_loading_is_opaque() {
        let r = ruby(false);
        for src in [
            "Dir[File.join(__dir__, 'support', '**', '*.rb')].each { |f| require f }\n",
            "require \"plugins/#{name}\"\n",
            "require File.expand_path('../x', __FILE__)\n",
            "load 'tasks/x.rake'\n",
            "autoload :Foo, 'foo'\n",
            "eval(File.read('x'))\n",
            "Object.const_get(name)\n",
            "%w[a b].each(&method(:require))\n",
        ] {
            assert!(r.extract("spec/h.rb", src).imports.contains(&"@all".to_string()), "{src}");
        }
        for src in ["x = params.require(:user)\n", "def load(x); end\nrequire 'json'\n", "# Dir['x'].each { require f }\n", "puts \"load the page\"\n"] {
            assert!(!r.extract("lib/h.rb", src).imports.contains(&"@all".to_string()), "{src}");
        }
        let i = idx(&["lib/a.rb", "spec/support/s.rb", "spec/x_spec.rb"]);
        assert_eq!(r.resolve("spec/h.rb", "@all", &i), vec!["lib/a.rb", "spec/support/s.rb"], "specs are not loaded, only helpers and code");
    }

    #[test]
    fn rails_autoload_is_opaque_only_in_rails() {
        let i = idx(&["app/models/user.rb", "spec/user_spec.rb"]);
        let e = ruby(true).extract("spec/user_spec.rb", "RSpec.describe User do end\n");
        assert!(e.imports.contains(&"@autoload".to_string()));
        assert_eq!(ruby(true).resolve("spec/user_spec.rb", "@autoload", &i), vec!["app/models/user.rb"]);
        assert!(ruby(false).resolve("spec/user_spec.rb", "@autoload", &i).is_empty());
    }

    #[test]
    fn shared_examples_link_by_name() {
        let r = ruby(false);
        let p = r.extract("spec/support/shared.rb", "RSpec.shared_examples 'a thing' do\nend\nshared_context :ctx do\nend\n");
        assert!(p.provides.contains(&"shared:a thing".to_string()) && p.provides.contains(&"shared:ctx".to_string()));
        let u = r.extract("spec/b_spec.rb", "it_behaves_like 'a thing'\ninclude_context :ctx\n");
        assert!(u.imports.contains(&"shared:a thing".to_string()) && u.imports.contains(&"shared:ctx".to_string()));
        assert!(r.extract("spec/b_spec.rb", "it_behaves_like name\n").imports.contains(&"@all".to_string()));
        let i = idx(&["spec/support/shared.rb"]);
        let mut i = i;
        i.provides.insert("shared:a thing".into(), vec!["spec/support/shared.rb".into()]);
        assert_eq!(r.resolve("spec/b_spec.rb", "shared:a thing", &i), vec!["spec/support/shared.rb"]);
    }

    #[test]
    fn fingerprint_ignores_comments_not_code_or_strings() {
        let a = "# note\nx = 1   # one\n\n=begin\nblock\n=end\ndef f\n    y  =  2\nend\n";
        let b = "x = 1\ndef f\n  y = 2\nend\n";
        assert_eq!(fp_ruby(a), fp_ruby(b));
        assert_ne!(fp_ruby("x = 1\n"), fp_ruby("x = 2\n"));
        assert_ne!(fp_ruby("s = 'a  b'\n"), fp_ruby("s = 'a b'\n"), "string spacing is code");
        assert_ne!(fp_ruby("# frozen_string_literal: true\nx\n"), fp_ruby("x\n"), "magic comments change behaviour");
        assert_ne!(fp_ruby("x = /a  b/\n"), fp_ruby("x = /a b/\n"), "regex spacing is code");
        assert_ne!(fp_ruby("t = <<~EOS\n  # not a comment\nEOS\n"), fp_ruby("t = <<~EOS\nEOS\n"), "heredoc bodies are data");
        assert_ne!(fp_ruby("a\n__END__\n# data 1\n"), fp_ruby("a\n__END__\n# data 2\n"));
        assert_ne!(fp_ruby("s = \"a\n# b\"\nx\n"), fp_ruby("s = \"a\"\nx\n"), "a multi-line string keeps its # lines");
    }

    #[test]
    fn full_run_triggers_cover_lockfile_and_config() {
        let t = ruby(false).full_run_triggers();
        for f in ["Gemfile", "Gemfile.lock", "*.gemspec", ".rspec", "Rakefile"] {
            assert!(t.iter().any(|x| x == f), "{f}");
        }
        assert!(!t.iter().any(|x| x.starts_with("config/")));
        assert!(ruby(true).full_run_triggers().iter().any(|x| x == "config/**"));
        let mut nested = ruby(true);
        nested.root = "svc".into();
        assert!(nested.full_run_triggers().iter().any(|x| x == "svc/config/**"));
    }

    #[test]
    fn helpers_and_rspec_requires_scope_to_the_project() {
        let mut r = ruby(false);
        r.implicit = rspec_requires("--color\n--require spec_helper\n-r ./support/boot\n--require=other\n");
        assert_eq!(r.implicit, vec!["spec_helper", "support/boot", "other"]);
        assert_eq!(r.scope_dir("spec/spec_helper.rb"), Some(String::new()), "named in .rspec");
        assert_eq!(r.scope_dir("spec/rails_helper.rb"), None, "not named: an ordinary require edge");
        assert_eq!(r.scope_dir("spec/support/boot.rb"), Some(String::new()));
        assert_eq!(r.scope_dir("lib/a.rb"), None);
    }

    #[test]
    fn run_commands_subset_and_all() {
        let mut r = ruby(false);
        r.prefix = vec!["bundle".into(), "exec".into()];
        let c = r.run_commands(&["spec/a_spec.rb".into(), "test/b_test.rb".into()], false);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].argv, vec!["bundle", "exec", "rspec", "./spec/a_spec.rb"]);
        assert_eq!(&c[1].argv[..5], &["bundle", "exec", "ruby", "-Itest", "-Ilib"]);
        assert_eq!(c[1].argv.last().unwrap(), "test/b_test.rb");
        let all = r.run_commands(&[], true);
        assert_eq!(all[0].argv, vec!["bundle", "exec", "rspec"]);
        assert_eq!(all[1].argv, vec!["bundle", "exec", "rake", "test"]);
        // a name rspec would parse as `file:line` runs the whole suite instead
        let odd = r.run_commands(&["spec/a:1_spec.rb".into()], false);
        assert_eq!(odd[0].argv, vec!["bundle", "exec", "rspec"]);
        let mut sub = ruby(false);
        sub.root = "svc".into();
        assert_eq!(sub.run_commands(&["svc/spec/a_spec.rb".into()], false)[0].argv, vec!["rspec", "./spec/a_spec.rb"]);
        assert_eq!(sub.run_commands(&["svc/spec/a_spec.rb".into()], false)[0].cwd, "svc");
        // a dash-named root spec file must still be passed (with the `./` prefix), not silently skipped
        let dash = ruby(false);
        assert_eq!(dash.run_commands(&["-x_spec.rb".into()], false)[0].argv, vec!["rspec", "./-x_spec.rb"]);
    }

    #[test]
    fn the_recorded_tier_loads_a_hook_through_rubyopt_and_steps_aside_for_simplecov() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let r = ruby(false);
        let run = r.coverage("test/a_test.rb", d.path(), scratch.path()).expect("a Minitest file is measured");
        assert_eq!(run.steps.len(), 1);
        let (cmd, env) = &run.steps[0];
        assert!(cmd.argv.contains(&"ruby".to_string()), "{:?}", cmd.argv);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        assert!(get("RUBYOPT").contains("-r") && get("RUBYOPT").contains("trimtest_cov.rb"), "{env:?}");
        assert!(scratch.path().join("trimtest_cov.rb").is_file() && !get("TRIMTEST_RB_DIR").is_empty());
        // A project that drives simplecov itself keeps the static graph.
        std::fs::write(d.path().join("Gemfile"), "gem 'simplecov', require: false\n").unwrap();
        assert!(r.coverage("test/a_test.rb", d.path(), scratch.path()).is_none());
        // rspec cannot take a path with `:` / `[]`: the run would be the whole suite, not this file.
        let d2 = tempfile::tempdir().unwrap();
        assert!(r.coverage("spec/a[1]_spec.rb", d2.path(), scratch.path()).is_none());
    }

    #[test]
    fn a_missing_report_a_child_or_a_spawn_makes_the_run_untraceable() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(d.path().join("lib")).unwrap();
        std::fs::write(d.path().join("lib/a.rb"), "A = 1\n").unwrap();
        let run = ruby(false).coverage("test/a_test.rb", d.path(), scratch.path()).unwrap();
        let dir = scratch.path().join("rb");
        let abs = |f: &str| d.path().join(f).display().to_string();
        let parse = || (run.parse)().unwrap();
        (run.before)();
        assert!(parse().unmapped, "no report at all");
        std::fs::write(dir.join("cov-10.tsv"), format!("{}\t1\n/gems/x.rb\t1\n", abs("lib/a.rb"))).unwrap();
        let c = parse();
        assert!(!c.unmapped && c.files.iter().eq(["lib/a.rb".to_string()].iter()), "gems outside the repo are not project files: {:?}", c.files);
        std::fs::write(dir.join("child-11"), "").unwrap();
        assert!(parse().unmapped, "a forked child that never reported");
        std::fs::write(dir.join("cov-11.tsv"), "").unwrap();
        assert!(!parse().unmapped, "the child reported");
        std::fs::write(dir.join("spawned"), "").unwrap();
        assert!(parse().unmapped, "another program ran");
    }

    #[test]
    fn processes_started_by_a_test_are_spotted_in_its_source() {
        let r = ruby(false);
        for src in ["system('make')", "`git rev-parse HEAD`", "Open3.capture2('x')", "spawn 'x'", "fork do\nend", "IO.popen('x')", "parallelize(workers: 2)"] {
            assert!(r.spawns_processes(src), "{src}");
        }
        assert!(!r.spawns_processes("expect(A.v).to eq 1\n# the system under test\n"));
    }

    fn detect_with_markers(gemfile: &str, markers: &[(&str, &[&str])]) -> Ruby {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Gemfile"), gemfile).unwrap();
        let mut m: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
        m.insert(String::new(), vec!["Gemfile".into()]);
        for (dir, names) in markers {
            m.insert(dir.to_string(), names.iter().map(|s| s.to_string()).collect());
        }
        detect(d.path(), "", &["Gemfile".to_string()], &m, &trimtest_core::config::Config::default()).expect("ruby project")
    }

    #[test]
    fn autoloading_apps_are_found_at_any_depth() {
        assert!(!detect_with_markers("gem 'rake'\n", &[]).rails);
        assert!(detect_with_markers("gem 'rake'\n", &[("config", &["application.rb"])]).rails);
        assert!(detect_with_markers("gem 'rake'\n", &[("spec/dummy/config", &["application.rb"])]).rails, "an engine's dummy app");
        assert!(detect_with_markers("gem 'rake'\n", &[("config", &["app.rb"])]).rails, "Hanami");
        assert!(detect_with_markers("gem 'zeitwerk'\n", &[]).rails, "Zeitwerk alone autoloads");
        assert!(detect_with_markers("gem 'dry-system'\n", &[]).rails);
    }

    #[test]
    fn spec_files_follow_the_runner_flag() {
        let mut r = ruby(false);
        r.rspec = false;
        r.prefix = vec![];
        let c = r.run_commands(&["spec/a_spec.rb".into()], false);
        assert_eq!(c.len(), 1);
        assert!(!c[0].argv.contains(&"rspec".to_string()), "a project without rspec runs `_spec.rb` through minitest: {:?}", c[0].argv);
        assert!(ruby(false).run_commands(&["spec/a_spec.rb".into()], false)[0].argv.contains(&"rspec".to_string()));
    }

    #[test]
    fn rspec_options_accept_the_attached_short_form() {
        assert_eq!(rspec_requires("-rspec_helper\n-r ./support/x\n--color\n"), vec!["spec_helper", "support/x"]);
    }

    #[test]
    fn the_bare_minitest_run_picks_up_test_prefixed_files() {
        let mut r = ruby(false);
        r.has_rakefile = false;
        let all = r.run_commands(&[], true);
        let script = all.iter().flat_map(|c| c.argv.clone()).find(|a| a.contains("Dir[")).unwrap_or_default();
        assert!(script.contains("test_*") && script.contains("*_test"), "{script}");
    }

    #[test]
    fn the_hook_watches_kernel_singleton_spawns_and_process_fork() {
        assert!(COVERAGE_HOOK.contains("Kernel.singleton_class.prepend"), "Kernel.system / Kernel.spawn bypass Object#system");
        assert!(COVERAGE_HOOK.contains("_fork"), "Ruby 3.1+ forks through Process._fork");
    }

    #[test]
    fn a_real_ruby_notes_kernel_system_and_process_fork() {
        let Some(bin) = std::env::var_os("TRIMTEST_RUBY_BIN") else { return };
        let scratch = tempfile::tempdir().unwrap();
        let hook = scratch.path().join("hook.rb");
        std::fs::write(&hook, COVERAGE_HOOK).unwrap();
        for (name, code, mark) in [("kernel", "Kernel.system('true')", "spawned"), ("process", "Process.spawn('true'); Process.wait", "spawned")] {
            let dir = scratch.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let st = std::process::Command::new(&bin).arg(format!("-r{}", hook.display())).arg("-e").arg(code).env("TRIMTEST_RB_DIR", &dir).status().unwrap();
            assert!(st.success());
            assert!(dir.join(mark).exists(), "{code} must leave `{mark}`");
        }
    }
}
