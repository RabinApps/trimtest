//! JUnit XML reports, written by hand (no XML dependency): one `testsuite` per adapter, one `testcase` per
//! test unit. CI dashboards (GitHub, GitLab, Jenkins, Launchable, Develocity, ...) read this format.

/// How one test unit ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Passed,
    /// Not run, with the reason.
    Skipped(String),
    /// The test ran and failed; `text` is the tail of the command's output.
    Failure {
        message: String,
        text: String,
    },
    /// The test could not be judged (timed out, could not start, out of time); `text` is the output tail, if any.
    Error {
        message: String,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub classname: String,
    pub name: String,
    pub status: Status,
    /// Free text shown with the case, such as a note that it passed only on retry.
    pub system_out: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suite {
    pub name: String,
    pub time_secs: f64,
    pub cases: Vec<Case>,
}

#[derive(Default)]
struct Counts {
    tests: usize,
    failures: usize,
    errors: usize,
    skipped: usize,
}

impl Counts {
    fn of(cases: &[Case]) -> Counts {
        let mut c = Counts { tests: cases.len(), ..Counts::default() };
        for case in cases {
            match case.status {
                Status::Passed => {}
                Status::Skipped(_) => c.skipped += 1,
                Status::Failure { .. } => c.failures += 1,
                Status::Error { .. } => c.errors += 1,
            }
        }
        c
    }

    fn attrs(&self) -> String {
        format!("tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\"", self.tests, self.failures, self.errors, self.skipped)
    }
}

/// Escape text for an XML attribute or element, dropping the control characters XML 1.0 forbids.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// The whole report: a `testsuites` root holding every suite.
pub fn render(suites: &[Suite]) -> String {
    let all: Vec<Case> = suites.iter().flat_map(|s| s.cases.iter().cloned()).collect();
    let total = Counts::of(&all);
    let time: f64 = suites.iter().map(|s| s.time_secs).sum();
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!("<testsuites name=\"trimtest\" {} time=\"{time:.3}\">\n", total.attrs()));
    for s in suites {
        let c = Counts::of(&s.cases);
        out.push_str(&format!("  <testsuite name=\"{}\" {} time=\"{:.3}\">\n", escape(&s.name), c.attrs(), s.time_secs));
        for case in &s.cases {
            out.push_str(&format!("    <testcase classname=\"{}\" name=\"{}\">\n", escape(&case.classname), escape(&case.name)));
            match &case.status {
                Status::Passed => {}
                Status::Skipped(msg) => out.push_str(&format!("      <skipped message=\"{}\"/>\n", escape(msg))),
                Status::Failure { message, text } => out.push_str(&element("failure", message, text)),
                Status::Error { message, text } => out.push_str(&element("error", message, text)),
            }
            if !case.system_out.is_empty() {
                out.push_str(&format!("      <system-out>{}</system-out>\n", escape(&case.system_out)));
            }
            out.push_str("    </testcase>\n");
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

fn element(tag: &str, message: &str, text: &str) -> String {
    if text.trim().is_empty() {
        format!("      <{tag} message=\"{}\"/>\n", escape(message))
    } else {
        format!("      <{tag} message=\"{}\">{}</{tag}>\n", escape(message), escape(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(name: &str, status: Status) -> Case {
        Case { classname: "node-test@pkg".into(), name: name.into(), status, system_out: String::new() }
    }

    #[test]
    fn counts_each_status_per_suite_and_in_the_root() {
        let suites = vec![
            Suite { name: "a".into(), time_secs: 1.5, cases: vec![case("ok", Status::Passed)] },
            Suite {
                name: "b".into(),
                time_secs: 0.25,
                cases: vec![
                    case("bad", Status::Failure { message: "exit status 1".into(), text: "boom".into() }),
                    case("broken", Status::Error { message: "timed out".into(), text: String::new() }),
                    case("later", Status::Skipped("dry run".into())),
                ],
            },
        ];
        let xml = render(&suites);
        assert!(xml.contains(r#"<testsuites name="trimtest" tests="4" failures="1" errors="1" skipped="1" time="1.750">"#), "{xml}");
        assert!(xml.contains(r#"<testsuite name="a" tests="1" failures="0" errors="0" skipped="0" time="1.500">"#), "{xml}");
        assert!(xml.contains(r#"<testsuite name="b" tests="3" failures="1" errors="1" skipped="1" time="0.250">"#), "{xml}");
        assert_eq!(xml.matches("<testcase ").count(), 4);
    }

    #[test]
    fn failures_carry_the_message_and_the_output_tail_escaped() {
        let suites =
            vec![Suite { name: "s".into(), time_secs: 0.0, cases: vec![case("t<1> & \"x\"", Status::Failure { message: "exit status 1".into(), text: "expected 3 < 4 & \u{1b}\n<bad>".into() })] }];
        let xml = render(&suites);
        assert!(xml.contains(r#"name="t&lt;1&gt; &amp; &quot;x&quot;""#), "{xml}");
        assert!(xml.contains(r#"<failure message="exit status 1">expected 3 &lt; 4 &amp; "#), "{xml}");
        assert!(xml.contains("&lt;bad&gt;</failure>"), "{xml}");
        assert!(!xml.contains('\u{1b}'), "XML 1.0 forbids control characters");
    }

    #[test]
    fn a_passing_case_is_an_empty_testcase_and_system_out_is_kept() {
        let mut c = case("flaky", Status::Passed);
        c.system_out = "FLAKY: passed on retry 1 of 2".into();
        let xml = render(&[Suite { name: "s".into(), time_secs: 0.0, cases: vec![c] }]);
        assert!(xml.contains("<testcase classname=\"node-test@pkg\" name=\"flaky\">\n      <system-out>FLAKY: passed on retry 1 of 2</system-out>\n    </testcase>"), "{xml}");
        assert!(xml.contains(r#"failures="0" errors="0" skipped="0""#));
    }
}
