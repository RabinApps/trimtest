use super::*;
use std::fs;

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (rel, body) in files {
        let p = d.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    d
}

fn load(files: &[(&str, &str)]) -> (tempfile::TempDir, Meson) {
    let d = tree(files);
    let m = Meson::load(d.path(), "", vec!["meson".into()]);
    (d, m)
}

fn build(text: &str) -> Meson {
    load(&[("meson.build", &format!("project('p', 'c')\n{text}"))]).1
}

fn sources(m: &Meson, unit: &str) -> Vec<String> {
    m.units.get(unit).unwrap_or_else(|| panic!("no unit {unit} in {:?}", m.units.keys())).sources.iter().cloned().collect()
}

fn names(m: &Meson, unit: &str) -> Vec<String> {
    m.units[unit].names.iter().flatten().cloned().collect()
}

#[test]
fn a_loop_over_a_table_of_tests() {
    let m = build("tests = [['test_a', ['t/a.c', 'src/a.c']], ['test_b', ['t/b.c']]]\nforeach t : tests\n  exe = executable(t[0], t[1] + ['src/compat.c'])\n  test(t[0], exe)\nendforeach\n");
    assert_eq!(sources(&m, "t/a.c"), ["src/a.c", "src/compat.c"]);
    assert_eq!(sources(&m, "t/b.c"), ["src/compat.c"]);
    assert_eq!(names(&m, "t/a.c"), ["test_a"]);
    assert!(!m.units["t/a.c"].any);
}

#[test]
fn libraries_and_dependencies_are_followed() {
    let m = build(
        "a = static_library('a', 'a.c')\nb = library('b', files('b.c'), link_with: a)\ndep = declare_dependency(link_with: b, sources: 'gen.h')\nx = dependency('x')\ntest('t', executable('t', 't.c', dependencies: [dep, x], objects: a.extract_all_objects(recursive: true)))\n",
    );
    assert_eq!(sources(&m, "t.c"), ["a.c", "b.c", "gen.h"]);
    assert!(!m.units["t.c"].any, "an installed dependency hides no project file");
}

#[test]
fn an_option_adds_what_every_configuration_has() {
    let m = build(
        "src = ['a.c']\nif get_option('x')\n  src += 'x.c'\nelif host_machine.system() == 'windows'\n  src += ['w.c']\nelse\n  src = ['z.c']\nendif\nsrc += get_option('y') ? 'y1.c' : 'y2.c'\ntest('t', executable('t', ['t.c'] + src))\n",
    );
    assert_eq!(sources(&m, "t.c"), ["a.c", "w.c", "x.c", "y1.c", "y2.c", "z.c"]);
    assert!(!m.units["t.c"].any);
}

#[test]
fn a_condition_that_is_known_takes_one_branch() {
    let m = build("on = true\nsrc = []\nif not on or 'a' in ['b']\n  src += 'no.c'\nelse\n  src += 'yes.c'\nendif\ntest('t', executable('t', 't.c', src))\n");
    assert_eq!(sources(&m, "t.c"), ["yes.c"]);
}

#[test]
fn leaving_a_loop_or_a_file_early_loses_nothing() {
    let m = build(
        "src = []\nforeach f : ['a', 'b']\n  if get_option(f)\n    src += f + '1.c'\n    continue\n  endif\n  src += f + '2.c'\nendforeach\nif get_option('q')\n  src += 'q.c'\n  subdir_done()\nendif\ntest('t', executable('t', 't.c', src))\n",
    );
    assert_eq!(sources(&m, "t.c"), ["a1.c", "a2.c", "b1.c", "b2.c"]);
    // What a file set before it may have ended early is seen by the file that entered it.
    let (_d, m) = load(&[
        ("meson.build", "project('p', 'c')\nsubdir('s')\ntest('t', executable('t', 't.c', src))\n"),
        ("s/meson.build", "src = files('a.c')\nif get_option('q')\n  src += files('q.c')\n  subdir_done()\nendif\nsrc += files('b.c')\n"),
    ]);
    assert_eq!(sources(&m, "t.c"), ["s/a.c", "s/b.c", "s/q.c"]);
}

#[test]
fn a_branch_inside_a_doubtful_loop_can_be_taken_back() {
    // The inner write happens in a branch of a branch; the outer `else` must still see the value from before.
    let m = build(
        "src = ['a.c']\nif get_option('x')\n  foreach i : get_option('l')\n    src = ['b.c']\n  endforeach\nelse\n  test('t', executable('t', 't.c', src))\nendif\ntest('u', executable('u', 'u.c', src))\n",
    );
    assert_eq!(sources(&m, "t.c"), ["a.c"]);
    assert_eq!(sources(&m, "u.c"), ["a.c", "b.c"]);
}

#[test]
fn many_options_stay_cheap() {
    let ifs: String = (0..60).map(|i| format!("if get_option('o{i}')\n  src += 'f{i}.c'\n  flag = 'f{i}'\nendif\n")).collect();
    let m = build(&format!("src = []\nflag = ''\n{ifs}test('t', executable('t', 't.c', src))\n"));
    assert_eq!(sources(&m, "t.c").len(), 60);
}

#[test]
fn computed_sources_can_be_any_file() {
    for src in ["run_command('ls').stdout().split()", "[get_option('f')]", "meson.current_build_dir() / 'x.c'", "undefined_name", "some.method()"] {
        let m = build(&format!("x = {src}\ntest('t', executable('t', 't.c', x))\n"));
        assert!(m.units["t.c"].any, "{src}");
        assert!(m.extract("t.c", "").imports.contains(&ANY_SPEC.to_string()));
        assert_eq!(m.notes().len(), 1, "{src}");
    }
}

#[test]
fn test_names_that_are_computed_run_the_whole_suite() {
    let m = build("n = run_command('x').stdout()\ntest(n, executable('t', 't.c'))\ntest('b', executable('b', 'b.c'))\n");
    assert!(m.units["t.c"].names.is_none());
    let argv = |t: &str| m.run_commands(&[t.to_string()], false).pop().unwrap().argv;
    assert!(argv("t.c").ends_with(&["--print-errorlogs".into()]));
    assert!(argv("b.c").ends_with(&["p:b".into()]));
}

#[test]
fn a_unit_is_the_file_only_that_program_has() {
    let main = "int main(void) { return 0; }\n";
    let (_d, m) = load(&[
        ("meson.build", "project('p', 'c')\nforeach n : ['a', 'b']\n  test(n, executable(n, 'runner.c', n + '-test.c', 'u.h'))\nendforeach\ntest('m', executable('m', 'util.c', 'm.c'))\n"),
        ("runner.c", main),
        ("m.c", main),
        ("util.c", "int u;\n"),
    ]);
    assert_eq!(m.units.keys().collect::<Vec<_>>(), ["a-test.c", "b-test.c", "m.c"]);
    assert_eq!(sources(&m, "a-test.c"), ["runner.c", "u.h"]);
}

#[test]
fn one_program_run_twice_is_one_unit() {
    let m = build("e = executable('t', 't.c')\ntest('one', e, args: ['1'])\ntest('two', e, args: ['2'])\n");
    assert_eq!(names(&m, "t.c"), ["one", "two"]);
}

#[test]
fn scripts_and_installed_programs() {
    let (_d, m) = load(&[
        (
            "meson.build",
            "project('p', 'c')\nlib = library('l', 'l.c')\ntest('s', find_program('t/run.py'), depends: lib)\nsh = find_program('sh')\ntest('w', sh, args: ['t0.sh'], workdir: meson.current_source_dir() / 't')\ntest('o', sh, args: ['-c', 'true'])\n",
        ),
        ("t/run.py", ""),
        ("t/t0.sh", ""),
    ]);
    assert_eq!(m.units.keys().collect::<Vec<_>>(), ["meson.build", "t/run.py", "t/t0.sh"]);
    assert!(m.units.values().all(|u| u.any), "a script can run anything the project builds");
    assert!(m.owns("t/run.py") && m.owns("meson.build") && !m.owns("t/other.py"));
    assert!(m.units["t/run.py"].reads.contains("t/**"));
}

#[test]
fn data_handed_to_a_test_is_read_by_it() {
    let (_d, m) = load(&[("meson.build", "project('p', 'c')\ntest('t', executable('t', 't.c'), args: ['--in=d/x.json', files('d/y.json')])\n"), ("d/x.json", ""), ("d/y.json", "")]);
    assert_eq!(m.extract("t.c", "").reads, ["d/x.json", "d/y.json"]);
}

#[test]
fn generated_sources_come_from_their_inputs() {
    let (_d, m) = load(&[
        (
            "meson.build",
            "project('p', 'c')\ngen = find_program('gen.py')\nh = custom_target('h', input: 'a.xml', output: 'a.h', command: [gen, '@INPUT@'])\ng = generator(gen, output: '@BASENAME@.c')\ntest('t', executable('t', 't.c', h, g.process('b.idl')))\nconfigure_file(input: 'config.h.in', output: 'config.h', configuration: configuration_data())\n",
        ),
        ("gen.py", ""),
    ]);
    assert_eq!(m.units["t.c"].reads.iter().collect::<Vec<_>>(), ["a.xml", "b.idl", "gen.py"]);
    assert!(!m.units["t.c"].any);
    assert!(m.full_run_triggers().contains(&"config.h.in".to_string()), "nothing says which source includes config.h");
}

#[test]
fn a_header_forced_on_the_command_line_reaches_everything() {
    let m = build("add_project_arguments(['-include', 'src/all.h'], language: 'c')\ntest('t', executable('t', 't.c', c_args: ['-includepre.h']))\n");
    for h in ["all.h", "pre.h"] {
        assert!(m.full_run_triggers().contains(&h.to_string()), "{h}");
    }
}

#[test]
fn include_directories_decide_unless_one_is_unknown() {
    let idx = |files: &[&str]| {
        let mut i = Index::default();
        for f in files {
            i.files.insert(f.to_string());
            i.provides.entry(cfamily::provides(f).remove(0)).or_default().push(f.to_string());
        }
        i
    };
    let i = idx(&["inc/a.h", "other/a.h"]);
    let m = build("test('t', executable('t', 't.c', include_directories: include_directories('inc')))\n");
    assert_eq!(m.resolve("t.c", "\"a.h\"", &i), ["inc/a.h"]);
    for more in ["include_directories: [include_directories('inc'), get_option('d')]", "include_directories: 'inc', c_args: '-I' + 'other'"] {
        let m = build(&format!("test('t', executable('t', 't.c', {more}))\n"));
        assert_eq!(m.resolve("t.c", "\"a.h\"", &i).len(), 2, "{more}");
    }
}

#[test]
fn an_unreadable_build_file_runs_everything() {
    let m = build("test('t', executable('t', 't.c'))\nx = (\n");
    assert!(m.run_all_reason(0).unwrap().contains("meson.build, line"));
    assert!(build("subdir(get_option('d'))\n").run_all_reason(0).is_some());
    assert!(m.has_tests());
    assert!(build("test('t', executable('t', 't.c'))\n").run_all_reason(1).is_none());
}

#[test]
fn odd_projects_do_not_hang_or_panic() {
    let (_d, _m) = load(&[("meson.build", "project('p')\nsubdir('.')\nsubdir('a')\n"), ("a/meson.build", "subdir('..')\nsubdir('../a')\n")]);
    build("x = [1]\nforeach a : range(1000)\n  foreach b : range(1000)\n    foreach c : range(1000)\n      x += 1\n    endforeach\n  endforeach\nendforeach\n");
    build("x = 1 / 0\ny = 'a'.format()\nz = '@9@'.format(1)\nw = 'é'.substring(-9, 9)\nv = [][3]\nu = -9223372036854775807 - 1\nt = -u\ns = u / -1\ntest()\nexecutable()\nfiles()\n");
}

#[test]
fn only_a_project_call_starts_a_project() {
    assert!(is_project("# c\nproject('a', 'c')\n") && is_project("project (\n 'a')"));
    assert!(!is_project("project_name = 'a'\nsubdir('b')\n"));
}

#[test]
fn names_are_literal_and_never_options() {
    assert_eq!(name_arg(Some("p"), "a*[1]?"), "p:a[*][[]1][?]");
    assert_eq!(name_arg(None, "-x"), "*:-x");
    assert_eq!(name_arg(Some("-p"), "a:b"), "*:a:b");
}

#[test]
fn an_existing_build_directory_is_used() {
    let (d, m) = load(&[("meson.build", "project('p', 'c')\ntest('t', executable('t', 't.c'))\n")]);
    let t = ["t.c".to_string()];
    let argvs = |m: &Meson| m.run_commands(&t, false).into_iter().map(|c| c.argv.join(" ")).collect::<Vec<_>>();
    assert_eq!(argvs(&m), ["meson setup build", "meson test -C build --print-errorlogs p:t"]);
    fs::create_dir_all(d.path().join("out/dbg/meson-private")).unwrap();
    fs::write(d.path().join("out/dbg/meson-private/coredata.dat"), "").unwrap();
    assert_eq!(argvs(&m), ["meson test -C out/dbg --print-errorlogs p:t"]);
    assert_eq!(m.run_commands(&[], true).len(), 1);
    assert!(m.run_commands(&["gone.c".into()], false).is_empty());
}

#[test]
fn a_test_that_did_not_run_is_reported() {
    let (d, m) = load(&[("meson.build", "project('p', 'c')\ntest('a', executable('a', 'a.c'))\ntest('b', executable('b', 'b.c'))\ntest('w', executable('w', 'w.c'))\n")]);
    let put = |rel: &str, text: &str| {
        let p = d.path().join("build").join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let all = ["a.c".to_string(), "b.c".to_string(), "w.c".to_string()];
    let before = std::time::SystemTime::now();
    assert_eq!(m.verify_ran(&all, before), all, "no build, no evidence");
    put("meson-private/coredata.dat", "");
    put("meson-info/intro-tests.json", r#"[{"name":"a"},{"name":"b"}]"#);
    put("meson-logs/testlog.json", "{\"name\":\"p:unit / a\",\"result\":\"OK\"}\n");
    assert_eq!(m.verify_ran(&all, before), ["b.c"], "`w` is not in this configuration");
    assert_eq!(m.verify_ran(&all, before + std::time::Duration::from_secs(60)), ["a.c", "b.c"], "an old log is no evidence");
}

/// A build file may be written to exhaust the reader. Whatever it gives up on must run every test.
#[test]
fn values_that_grow_without_end_are_given_up() {
    let times = |line: &str| line.repeat(60);
    let words = |n: usize, p: &str| (0..n).map(|i| format!("{p}{i}")).collect::<Vec<_>>().join(" ");
    let test = "test('a', executable('a', x))\n";
    let cases = [
        format!("x = ['a.c']\n{}{test}", times("x += x\n")),
        format!("x = ['a.c']\n{}{test}", times("x = x + x\n")),
        format!("x = ['a.c']\n{}{test}", times("x = [x, x]\n")),
        format!("x = {{'k': 'a.c'}}\n{}{test}", times("x = {'k': x, 'l': x}\n")),
        format!("x = 'a'\n{}{test}", times("x += x\n")),
        format!("x = 'aa'\n{}{test}", times("x = x.replace('a', x)\n")),
        format!("x = 'a'\n{}{test}", times("x = '@0@@0@'.format(x)\n")),
        format!("x = 'a'\n{}{test}", times("x = f'@x@@x@'\n")),
        format!("x = 'a'\n{}{test}", times("x = x.join([x, x, x])\n")),
        format!("x = '{}'.split()\nif get_option('o')\n x = '{}'.split()\nendif\n{test}", words(40_000, "a"), words(40_000, "b")),
    ];
    for text in cases {
        let start = std::time::Instant::now();
        let m = build(&text);
        let head = &text[..text.len().min(80)];
        assert!(start.elapsed().as_secs() < 20, "{head}");
        assert!(m.run_all_reason(1).is_some() || m.units.values().all(|u| u.any), "{head}: {:?}", m.units.keys());
    }
}
