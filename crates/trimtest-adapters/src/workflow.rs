//! The shell scripts in a GitHub Actions workflow, with the directory each runs in. Reads the lines and their
//! indentation, which is all that the `run` steps of a workflow need, instead of pulling in a YAML parser.

/// A `run` script and its directory, relative to the repository root (`""` without a `working-directory`).
#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    pub dir: String,
    pub script: String,
}

#[derive(Default)]
struct Open {
    /// Where the keys of the step start.
    indent: usize,
    dir: Option<String>,
    script: Option<String>,
}

/// A scalar on the line of its key: without its quotes, or without a comment.
fn scalar(v: &str) -> String {
    let v = v.trim();
    // The closing quote may be followed by a comment.
    let quoted = |q: char| v.strip_prefix(q).and_then(|v| v.split(" #").next()?.trim_end().strip_suffix(q).or_else(|| v.strip_suffix(q)));
    if let Some(inner) = quoted('"') {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = quoted('\'') {
        return inner.replace("''", "'");
    }
    v.split(" #").next().unwrap_or(v).trim().to_string()
}

pub fn steps(text: &str) -> Vec<Step> {
    let mut out = Vec::new();
    // `defaults: run: working-directory:` of the workflow and of the current job, with the indentation of `defaults`.
    let mut defaults: Vec<(usize, String)> = Vec::new();
    let mut defaults_at = None;
    let mut open: Option<Open> = None;
    let mut close = |open: &mut Option<Open>, defaults: &[(usize, String)]| {
        if let Some(Open { dir, script: Some(script), .. }) = open.take() {
            out.push(Step { dir: dir.or_else(|| defaults.last().map(|(_, d)| d.clone())).unwrap_or_default(), script });
        }
    };
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let (mut key, mut indent) = (line.trim_start(), line.len() - line.trim_start().len());
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        if open.as_ref().is_some_and(|o| indent < o.indent) {
            close(&mut open, &defaults);
        }
        defaults.retain(|(at, _)| indent >= *at);
        while let Some(item) = key.strip_prefix("- ") {
            indent += key.len() - item.trim_start().len();
            key = item.trim_start();
            open = Some(Open { indent, ..Default::default() });
        }
        let Some((name, value)) = key.split_once(':') else { continue };
        if name == "defaults" {
            defaults_at = Some(indent);
        }
        let in_step = open.as_ref().is_some_and(|o| o.indent == indent);
        if name == "working-directory" {
            let dir = scalar(value).trim_start_matches("./").trim_end_matches('/').to_string();
            match open.as_mut().filter(|_| in_step) {
                Some(step) => step.dir = Some(dir),
                None => defaults.extend(defaults_at.filter(|_| open.is_none()).map(|at| (at, dir))),
            }
        } else if name == "run" && in_step {
            let block = value.trim_start().starts_with(['|', '>']);
            let mut script = if block { String::new() } else { scalar(value) };
            while block && lines.peek().is_some_and(|l| l.trim().is_empty() || l.len() - l.trim_start().len() > indent) {
                script.push_str(lines.next().unwrap_or_default().trim());
                script.push(if value.trim_start().starts_with('>') { ' ' } else { '\n' });
            }
            if let Some(step) = &mut open {
                step.script = Some(script);
            }
        }
    }
    close(&mut open, &defaults);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_has_its_own_directory_and_its_whole_script() {
        let text = r#"on: push
defaults:
  run:
    working-directory: ./all
jobs:
  one:
    defaults:
      run:
        working-directory: one
    steps:
      - uses: actions/checkout@v9
      - name: a
        run: |
          cd sub

          node x.js
        working-directory: "a"
      - run: 'node y.js' # twice
      # - run: node off.js
  two:
    steps:
    - working-directory: b
      run: node z.js # why
    - run: "node \"q.js\""
    - run: >
        node
        long.js
"#;
        let got: Vec<(String, String)> = steps(text).into_iter().map(|s| (s.dir, s.script)).collect();
        let want = [("a", "cd sub\n\nnode x.js\n"), ("one", "node y.js"), ("b", "node z.js"), ("all", "node \"q.js\""), ("all", "node long.js ")];
        assert_eq!(got, want.map(|(d, s)| (d.to_string(), s.to_string())));
    }
}
