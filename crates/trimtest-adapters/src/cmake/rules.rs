//! What a generated file is made from. CMake's File API names the outputs of custom commands but not their inputs, so
//! those come from the build files CMake wrote (Ninja and Makefiles).
use std::collections::BTreeMap;
use std::path::Path;

/// Output -> inputs, both as absolute, `/`-separated paths. `None` for a generator whose build files are not read.
pub type Rules = Option<BTreeMap<String, Vec<String>>>;

pub fn read(build: &Path, generator: &str) -> Rules {
    let base = trimtest_core::adapter::norm_slashes(&build.to_string_lossy());
    let mut out = BTreeMap::new();
    if generator.starts_with("Ninja") {
        ninja(&std::fs::read_to_string(build.join("build.ninja")).ok()?, &base, &mut out);
        // "Ninja Multi-Config" keeps the rules in one file per configuration.
        for e in std::fs::read_dir(build.join("CMakeFiles")).ok()?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("impl-") && n.ends_with(".ninja") {
                ninja(&std::fs::read_to_string(e.path()).ok()?, &base, &mut out);
            }
        }
        return Some(out);
    }
    if !generator.contains("Makefiles") {
        return None;
    }
    let dirs = std::fs::read_to_string(build.join("CMakeFiles/TargetDirectories.txt")).ok()?;
    for d in dirs.lines() {
        if let Ok(t) = std::fs::read_to_string(Path::new(d).join("build.make")) {
            make(&t, &base, &mut out);
        }
    }
    Some(out)
}

fn absolute(base: &str, p: &str) -> String {
    let p = trimtest_core::adapter::norm_slashes(p);
    if p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') {
        p
    } else {
        format!("{base}/{p}")
    }
}

fn ninja(text: &str, base: &str, out: &mut BTreeMap<String, Vec<String>>) {
    let text = text.replace("\r\n", "\n").replace("$\n", " ");
    for line in text.lines().filter_map(|l| l.strip_prefix("build ")) {
        let (left, right) = split_colon(line);
        let mut words = ninja_words(right).into_iter();
        if words.next().as_deref() != Some("CUSTOM_COMMAND") {
            continue;
        }
        let inputs: Vec<String> = words.filter(|w| !matches!(w.as_str(), "|" | "||")).map(|w| absolute(base, &w)).collect();
        for o in ninja_words(left).into_iter().filter(|w| w != "|") {
            out.entry(absolute(base, &o)).or_default().extend(inputs.iter().cloned());
        }
    }
}

/// Split at the first `:` that is not escaped (`$:`).
fn split_colon(line: &str) -> (&str, &str) {
    let b = line.as_bytes();
    let at = (0..b.len()).find(|&i| b[i] == b':' && (i == 0 || b[i - 1] != b'$'));
    at.map_or((line, ""), |i| (&line[..i], &line[i + 1..]))
}

fn ninja_words(s: &str) -> Vec<String> {
    let s = s.replace("${cmake_ninja_workdir}", "");
    let mut out = vec![String::new()];
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '$' => out.last_mut().unwrap().extend(chars.next()),
            ' ' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

/// `out: input` lines, one input each. Compile and link rules are in these files too; their entries do no harm,
/// because only generated sources are looked up.
fn make(text: &str, base: &str, out: &mut BTreeMap<String, Vec<String>>) {
    for line in text.lines().filter(|l| !l.starts_with(['\t', '#', '.', ' '])) {
        let Some((o, i)) = line.split_once(": ") else { continue };
        let undo = |s: &str| absolute(base, &s.trim().replace("\\ ", " ").replace("$$", "$").replace("\\#", "#"));
        if !i.trim().is_empty() && !o.contains('=') {
            out.entry(undo(o)).or_default().push(undo(i));
        }
    }
    // Further outputs of one command name the first: `b.h: a.h` and an empty recipe, which the loop above covers.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ninja_custom_commands() {
        let mut m = BTreeMap::new();
        ninja("build g.cpp g.h | ${cmake_ninja_workdir}g.cpp: CUSTOM_COMMAND /s/a$ b.txt $\n  /s/c | gen || order\n  COMMAND = x\nbuild a.o: CXX_COMPILER /s/a.cpp\n", "/b", &mut m);
        assert_eq!(m["/b/g.h"], ["/s/a b.txt", "/s/c", "/b/gen", "/b/order"]);
        assert!(!m.contains_key("/b/a.o"));
    }

    #[test]
    fn makefile_custom_commands() {
        let mut m = BTreeMap::new();
        make("g.cpp: /s/g.txt\ng.cpp: tools/gen\n\t@echo x: y\nCMAKE = /usr/bin/cmake\n", "/b", &mut m);
        assert_eq!(m["/b/g.cpp"], ["/s/g.txt", "/b/tools/gen"]);
        assert_eq!(m.len(), 1);
    }
}
