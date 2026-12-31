//! `trimtest select`.

use anyhow::{Context, Result};
use std::path::Path;
use trimtest_core::{Adapter, Selection};

use super::shared::{compute, nothing_to_run, print_selection, run_shape, write_last, Computed, LastCtx};
use crate::{Format, Level, Scope, TierArg};

/// The flags of `trimtest select`.
pub(crate) struct SelectOpts {
    pub(crate) base: Option<String>,
    pub(crate) full: bool,
    pub(crate) json: bool,
    pub(crate) paths: bool,
    pub(crate) tier: TierArg,
    pub(crate) format: Format,
    pub(crate) estimate: bool,
    pub(crate) exit_code: bool,
    pub(crate) scope: Scope,
}

pub(crate) fn select_cmd(root: &Path, o: SelectOpts, level: Level) -> Result<()> {
    let SelectOpts { base, full, json, paths, tier, format, estimate, exit_code, scope } = o;
    let base_ref = base.clone();
    let Computed { adapters, sel, base_id, untracked, .. } = compute(root, base, full, tier.into(), &scope)?;
    write_last(root, &sel, &LastCtx { base_ref: base_ref.as_deref().filter(|_| !full), base_id: &base_id, tier: tier.into() });
    let format = if json { Format::Json } else { format };
    let reasons = uncertainty(&adapters, &sel);
    if format == Format::Json {
        println!("{}", serde_json::to_string_pretty(&selection_json(&sel, &reasons)?)?);
    } else if paths {
        for a in &sel.adapters {
            for t in &a.selected {
                println!("{}", t.test);
            }
        }
    } else {
        print_selection(&sel, &untracked, level);
        if estimate {
            print_estimate(root, &sel)?;
        }
        if level != Level::Quiet {
            if let Some(hint) = coverage_hint(&sel, (base_ref.is_some() && !full).then_some(base_id.as_str()), matches!(tier, TierArg::Static)) {
                eprintln!("{hint}");
            }
        }
    }
    if format == Format::Github {
        github_output(&adapters, &sel)?;
    }
    if format != Format::Json {
        for r in &reasons {
            eprintln!("trimtest: uncertain: {r}");
        }
    }
    // Notes are advisory and stderr only: they stay out of stdout and JSON, in every format.
    for a in &adapters {
        for line in note_lines(&a.name(), &a.notes()) {
            eprintln!("{line}");
        }
    }
    if exit_code {
        let code = select_exit_code(&sel, !reasons.is_empty());
        if code != 0 {
            crate::signals::exit(code);
        }
    }
    Ok(())
}

/// The savings line for `select --estimate`, from the durations in the recorded map.
fn print_estimate(root: &Path, sel: &Selection) -> Result<()> {
    let rec = trimtest_core::Map::load(root)?.map(|m| m.rec).unwrap_or_default();
    let e = trimtest_core::estimate::estimate(sel, &rec);
    println!("trimtest: selected {} of {} test(s)", e.selected, e.total);
    match e.saved_percent() {
        Some(pct) => println!(
            "trimtest: estimated saving {pct:.0}% of recorded test time ({} of {} timed test(s) selected; {} selected test(s) have no recorded duration)",
            e.selected_timed,
            e.total_timed,
            e.selected - e.selected_timed
        ),
        None => println!("trimtest: no recorded durations; run `trimtest record --coverage` to estimate the saving"),
    }
    Ok(())
}

/// `w` quoted for a POSIX shell when it holds more than plain characters.
fn shell_word(w: &str) -> String {
    if !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c)) {
        w.to_string()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}

/// Write `any`, `count` and `matrix` for GitHub Actions (`needs.x.outputs.matrix` with `fromJSON`).
pub(crate) fn github_output(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Result<()> {
    let mut matrix = Vec::new();
    let mut count = 0;
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let full = s.full.is_some();
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        count += if full { s.total_tests } else { tests.len() };
        let (full, size) = run_shape(a.as_ref(), s);
        for batch in if full { vec![Vec::new()] } else { tests.chunks(size).map(|c| c.to_vec()).collect() } {
            // A follow-up needs what the commands before it left behind, so they are one job.
            let late = a.follow_up_commands(&batch, full);
            if !late.is_empty() {
                let steps: Vec<String> = a.run_commands(&batch, full).iter().chain(&late).map(|c| c.argv.iter().map(|w| shell_word(w)).collect::<Vec<_>>().join(" ")).collect();
                let cwd = late[0].cwd.clone();
                matrix.push(serde_json::json!({ "adapter": a.name(), "cwd": if cwd.is_empty() { ".".to_string() } else { cwd }, "command": steps.join(" && ") }));
                continue;
            }
            for c in a.run_commands(&batch, full) {
                matrix.push(serde_json::json!({ "adapter": a.name(), "cwd": if c.cwd.is_empty() { ".".to_string() } else { c.cwd.clone() }, "command": c.argv.join(" ") }));
            }
        }
    }
    let body = format!("any={}\ncount={}\nmatrix={}\n", !matrix.is_empty(), count, serde_json::to_string(&serde_json::json!({ "include": matrix }))?);
    match std::env::var("GITHUB_OUTPUT") {
        Ok(path) if !path.is_empty() => {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&path).with_context(|| format!("cannot write {path}"))?;
            f.write_all(body.as_bytes())?;
        }
        _ => print!("{body}"),
    }
    Ok(())
}

/// Fewest tests in a SwiftPM package for the hint below to apply; smaller packages select little either way.
const HINT_MIN_TESTS: usize = 20;

/// A SwiftPM selection that covers most of the package through name links is what a single large target
/// produces from the static graph. Recording with coverage can narrow those graph picks.
/// Returns the hint for stderr, if this selection is one.
///
/// `static_tier` (`--tier static`) ignores recordings, so no hint. `base_commit` is the merge-base of `--base`
/// and HEAD, when `--base` is used: a recording is used only when it was made at that commit, so the advice
/// names it instead of suggesting a recording that this command would not use.
pub(crate) fn coverage_hint(sel: &Selection, base_commit: Option<&str>, static_tier: bool) -> Option<String> {
    if static_tier {
        return None;
    }
    sel.adapters.iter().find_map(|a| {
        let wide = a.full.is_none() && a.total_tests >= HINT_MIN_TESTS;
        // Only graph picks are name links; failed-last-run and new-test picks are required reruns.
        let graph = a.selected.iter().filter(|t| t.tier == "static").count();
        let recorded = a.selected.iter().any(|t| t.tier == "recorded");
        (a.adapter.starts_with("swiftpm") && wide && !recorded && graph * 100 >= a.total_tests * 90).then(|| {
            let advice = match base_commit {
                None => "`trimtest record --coverage` (then `select` again) narrows those graph picks to the tests that run the changed code; required reruns still run.".to_string(),
                Some(c) => {
                    let short: String = c.chars().take(10).collect();
                    format!(
                        "A recording applies only at the merge-base of this `--base` and HEAD, {short}. Check that commit out, \
                         run `trimtest record --coverage`, return to this checkout, and select again with the same `--base`."
                    )
                }
            };
            format!("trimtest: {} selects {} of {} tests, {graph} of them from the static graph (name links in one large target). {advice}", a.adapter, a.selected.len(), a.total_tests)
        })
    })
}

/// The stderr lines for one adapter's notes: `trimtest: {adapter}: {note}`.
pub(crate) fn note_lines(adapter: &str, notes: &[String]) -> Vec<String> {
    notes.iter().map(|n| format!("trimtest: {adapter}: {n}")).collect()
}

/// Why a selection may be missing tests (empty = nothing is in doubt): selected tests no runner can run
/// here, and changed files no test is known to reach (unless everything is selected anyway).
pub(crate) fn uncertainty(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Vec<String> {
    let mut out = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        // Configured but nothing found: never let that read as "nothing to run".
        if let Some(r) = a.run_all_reason(s.total_tests) {
            out.push(format!("{}: {r}", s.adapter));
        }
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        let missing = a.unrunnable(&tests);
        if !missing.is_empty() {
            out.push(format!("{} selected test(s) cannot be run by {}: {}", missing.len(), a.name(), missing.join(", ")));
        }
    }
    if !sel.unobserved.is_empty() && !sel.adapters.iter().all(|a| a.full.is_some()) {
        let (partly, unreached): (Vec<String>, Vec<String>) = sel.unobserved.iter().cloned().partition(|u| sel.partly_reached.contains(u));
        if !unreached.is_empty() {
            out.push(format!("{} changed file(s) are not known to affect any test: {}", unreached.len(), unreached.join(", ")));
        }
        if !partly.is_empty() {
            out.push(format!("{} changed file(s) may affect end-to-end tests that were not selected: {}", partly.len(), partly.join(", ")));
        }
    }
    out
}

/// The selection as JSON, plus `uncertain` and `uncertain_reasons` (see [`uncertainty`]).
pub(crate) fn selection_json(sel: &Selection, reasons: &[String]) -> Result<serde_json::Value> {
    let mut v = serde_json::to_value(sel)?;
    if let Some(o) = v.as_object_mut() {
        o.insert("uncertain".into(), serde_json::json!(!reasons.is_empty()));
        o.insert("uncertain_reasons".into(), serde_json::json!(reasons));
    }
    Ok(v)
}

/// `select --exit-code`: 1 when anything is selected (this outranks uncertainty, as `run`'s 1 outranks 3),
/// else 3 when the selection is uncertain, else 0.
pub(crate) fn select_exit_code(sel: &Selection, uncertain: bool) -> i32 {
    if sel.adapters.iter().any(|a| !a.selected.is_empty() || a.full.is_some()) {
        1
    } else if uncertain {
        3
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trimtest_core::select::{AdapterSelection, SelectedTest};

    fn pick(test: &str, tier: &str) -> SelectedTest {
        SelectedTest { test: test.into(), reason: "x".into(), rank: 2, reasons: vec![], tier: tier.into(), recorded_only: tier == "recorded", files: vec![], units: vec![], more_reasons: 0 }
    }

    fn sel(adapter: &str, total: usize, picks: Vec<SelectedTest>, full: Option<&str>) -> Selection {
        Selection {
            baseline: "HEAD~1".into(),
            changed: vec!["a.swift".into()],
            unobserved: vec![],
            partly_reached: vec![],
            adapters: vec![AdapterSelection { adapter: adapter.into(), full: full.map(Into::into), total_tests: total, selected: picks, reached: Vec::new() }],
        }
    }

    fn many(n: usize, tier: &str) -> Vec<SelectedTest> {
        (0..n).map(|i| pick(&format!("T{i}"), tier)).collect()
    }

    #[test]
    fn hints_when_a_swiftpm_selection_covers_most_tests_statically() {
        assert!(coverage_hint(&sel("swiftpm", 482, many(476, "static"), None), None, false).is_some());
        assert!(coverage_hint(&sel("swiftpm@pkg", 100, many(90, "static"), None), None, false).is_some());
    }

    #[test]
    fn no_hint_for_a_narrow_selection_a_recording_or_a_small_package() {
        assert!(coverage_hint(&sel("swiftpm", 482, many(14, "static"), None), None, false).is_none());
        assert!(coverage_hint(&sel("swiftpm", 482, many(476, "recorded"), None), None, false).is_none());
        assert!(coverage_hint(&sel("swiftpm", 10, many(10, "static"), None), None, false).is_none());
        assert!(coverage_hint(&sel("swiftpm", 482, many(0, "static"), Some("full")), None, false).is_none());
    }

    #[test]
    fn required_reruns_do_not_count_as_name_links() {
        // 20 tests, all failed last run (tier "rule"): nothing here is name-linked, so no hint.
        assert!(coverage_hint(&sel("swiftpm", 20, many(20, "rule"), None), None, false).is_none());
        // 18 of 20 graph picks plus 2 required reruns still reads as broad graph selection.
        let mut picks = many(18, "static");
        picks.extend(many(2, "rule"));
        let hint = coverage_hint(&sel("swiftpm", 20, picks, None), None, false).unwrap();
        assert!(hint.contains("18 of them from the static graph"), "{hint}");
    }

    #[test]
    fn no_hint_under_static_tier() {
        assert!(coverage_hint(&sel("swiftpm", 482, many(476, "static"), None), None, true).is_none());
    }

    #[test]
    fn base_advice_says_a_recording_must_match_the_base() {
        let hint = coverage_hint(&sel("swiftpm", 482, many(476, "static"), None), Some("0123456789abcdef"), false).unwrap();
        assert!(hint.contains("merge-base"), "{hint}");
        assert!(!hint.contains("(then `select` again) narrows"), "{hint}");
    }

    #[test]
    fn no_hint_for_other_adapters() {
        assert!(coverage_hint(&sel("cargo", 482, many(476, "static"), None), None, false).is_none());
    }

    #[test]
    fn each_note_is_printed_once_with_its_adapter() {
        let notes = vec!["Package.swift:4: a dependency edit opens every target".to_string(), "Package.swift:6: a computed path".to_string()];
        assert_eq!(note_lines("swiftpm", &notes), vec!["trimtest: swiftpm: Package.swift:4: a dependency edit opens every target", "trimtest: swiftpm: Package.swift:6: a computed path"]);
        assert!(note_lines("cargo", &[]).is_empty());
    }
}
