use super::*;

/// What a script at `tests/x.ps1` uses.
fn used(src: &str) -> Vec<String> {
    paths::uses("tests/x.ps1", src, &|p| escaped(p)).globs.into_iter().filter(|g| !g.ends_with("/**") || g.matches("**").count() > 1).collect()
}

fn reads(src: &str, file: &str) -> bool {
    paths::uses("tests/x.ps1", src, &|p| escaped(p)).globs.iter().any(|g| glob::matches(g, file))
}

fn load(files: &[(&str, &str)]) -> Option<Pester> {
    let d = tempfile::tempdir().unwrap();
    for (p, src) in files {
        std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
        std::fs::write(d.path().join(p), src).unwrap();
    }
    Pester::load(d.path(), vec!["pwsh".into()])
}

#[test]
fn paths_are_followed_from_the_directory_of_the_script() {
    for src in [
        r#". "$PSScriptRoot\..\lib\a.ps1""#,
        r". $PSScriptRoot/../lib/a.ps1",
        r". (Join-Path $PSScriptRoot '..\lib\a.ps1')",
        r". (Join-Path (Split-Path -Parent $PSScriptRoot) 'lib' 'a.ps1')",
        r"$here = Split-Path -Parent $MyInvocation.MyCommand.Path; . (Join-Path -Path $here -ChildPath '../lib/a.ps1')",
        r"$root = (Get-Item $PSScriptRoot).Parent.FullName; $lib = Join-Path $root lib; Import-Module ($lib + '\a.ps1')",
        r"$root = $PSScriptRoot | Split-Path; . ([IO.Path]::Combine($root, 'lib', 'a.ps1'))",
        r#"function f { . "$script:lib/a.ps1" }; $script:lib = [System.IO.Path]::GetFullPath("$PSScriptRoot/../lib")"#,
        "$x = @{\n Data = Get-Content -LiteralPath (Join-Path $PSScriptRoot '..\\lib\\a.ps1') -Raw\n}",
        "$x.Data = Get-Content \"$PSScriptRoot\\..\\lib\\a.ps1\"",
        "if (-not (Test-Path \"$(Split-Path $PSScriptRoot)\\lib\\a.ps1\")) { throw 'no' }",
        "& `\n  \"$PSScriptRoot\\..\\lib\\a.ps1\" -Force",
        "foreach ($f in @('b', 'a')) { . \"$PSScriptRoot/../lib/$f.ps1\" }",
    ] {
        assert!(reads(src, "lib/a.ps1") && !reads(src, "lib/c.ps1") && !reads(src, "other/a.ps1"), "{src}: {:?}", used(src));
    }
}

#[test]
fn a_path_with_an_unknown_start_means_every_file_that_ends_like_it() {
    let src = r"param($Root) . (Join-Path $Root 'lib\a.ps1')";
    assert!(reads(src, "lib/a.ps1") && reads(src, "deep/lib/a.ps1") && !reads(src, "lib/b.ps1"));
    // And one with an unknown end is the directory.
    let src = r#". "$PSScriptRoot\..\lib\$name""#;
    assert!(reads(src, "lib/a.ps1") && reads(src, "lib/deep/a.ps1") && !reads(src, "src/a.ps1"));
}

#[test]
fn a_script_found_by_the_name_of_its_test() {
    for src in [". $PSCommandPath.Replace('.Tests.ps1', '.ps1')", "$here = Split-Path -Parent $PSCommandPath; $sut = (Split-Path -Leaf $PSCommandPath) -replace '\\.Tests\\.', '.'; . \"$here\\$sut\""]
    {
        assert!(reads(src, "tests/y.ps1") && !reads(src, "lib/y.ps1"), "{src}: {:?}", used(src));
    }
}

#[test]
fn listings_are_their_directory_or_the_names_they_ask_for() {
    assert!(reads("Get-ChildItem $PSScriptRoot/data", "tests/data/a/b.json"));
    let src = "Get-ChildItem -Path (Join-Path $PSScriptRoot data) -Filter *.json -Recurse";
    assert!(reads(src, "tests/data/a/b.json") && reads(src, "tests/data/b.json") && !reads(src, "tests/data/b.txt"), "{:?}", used(src));
    assert!(reads("Get-ChildItem -Recurse", "any/thing.cs"));
    assert!(reads("Get-Thing -Root (Split-Path $PSScriptRoot)", "any/thing.cs"), "whoever gets the whole repository may read all of it");
}

#[test]
fn what_is_no_file_of_the_repository_is_left_out() {
    for src in [
        "Join-Path $TestDrive 'src\\a.cs'",
        "Get-Content \"$env:TEMP\\src\\a.cs\"",
        "Get-Content 'C:\\src\\a.cs'",
        "Invoke-WebRequest 'https://x.org/src/a.cs'",
        "# . $PSScriptRoot/../src/a.cs\n<# Get-Content src/a.cs #>",
        "Write-Host \"$(Split-Path $PSScriptRoot)\"",
        "if ($full -eq (Split-Path $PSScriptRoot)) { }",
        "$x -match '^\\s*\\d+$'",
    ] {
        assert!(!reads(src, "src/a.cs"), "{src}: {:?}", used(src));
    }
}

#[test]
fn a_build_tool_may_use_anything() {
    assert!(reads("& dotnet build", "src/a.cs") && reads("dotnet.exe test x.csproj", "src/a.cs"));
}

#[test]
fn a_script_or_module_that_cannot_be_told_is_any_of_them() {
    let any = |src: &str| paths::uses("x.ps1", src, &|p| p.to_string()).any_script;
    assert!(any(". $given") && any("Import-Module $env:ModuleManifest"));
    assert!(!any("Import-Module Pester") && !any(". ([scriptblock]::Create($text))") && !any("Get-ChildItem $PSScriptRoot | % { . $_.FullName }"));
    assert!(reads("Import-Module My", "src/My/My.psm1") && reads("using module ..\\My.psm1", "My.psm1"));
}

#[test]
fn broken_scripts_end() {
    for src in ["(", ")", "$(", "@'\n", "\"$(", "${", "$x = (", "[", "foreach ($x in", "| | |", "`", "a.b(", "$x.(", "()", "$a = ()", "{ } ( [", "'", "<#", "& ", ". ", "= ="] {
        used(src);
    }
}

#[test]
fn only_files_with_describe_blocks_are_tests() {
    assert!(load(&[("a.Tests.ps1", "Write-Host 'Describe'"), ("b.ps1", "Describe x { }")]).is_none());
    let p = load(&[("src/Get-A.Tests.ps1", "Describe 'a' { }"), ("src/Get-A.ps1", "")]).unwrap();
    let e = p.extract("src/Get-A.Tests.ps1", "describe 'a' { }");
    assert!(e.is_test && e.reads.iter().any(|g| glob::matches(g, "src/Get-A.ps1")));
    assert!(!p.extract("src/b.ps1", "Describe 'a' { }").is_test);
}

#[test]
fn names_are_found_in_any_case_as_on_windows() {
    let p = load(&[("x.Tests.ps1", "Describe 'a' { }"), ("Lib/Tool,One.PS1", ""), ("lib/b.ps1", "")]).unwrap();
    let e = p.extract("x.Tests.ps1", "Describe 'a' { . \"$PSScriptRoot\\LIB\\tool,one.ps1\" }");
    assert!(e.reads.iter().any(|g| glob::matches(g, "Lib/Tool,One.PS1")), "{:?}", e.reads);
    let idx = Index { files: ["Lib/Tool,One.PS1".to_string(), "lib/b.ps1".to_string()].into(), provides: Default::default() };
    let found: BTreeSet<String> = e.imports.iter().flat_map(|i| p.resolve("x.Tests.ps1", i, &idx)).collect();
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["Lib/Tool,One.PS1"]);
}

#[test]
fn one_command_runs_the_files_and_fails_with_them() {
    let p = load(&[("a.Tests.ps1", "Describe 'a' { }")]).unwrap();
    let argv = &p.run_commands(&["a.Tests.ps1".into(), "it's/b.Tests.ps1".into()], false)[0].argv;
    assert_eq!(argv[..2], ["pwsh", "-Command"]);
    assert!(argv[2].starts_with("$r = Invoke-Pester './a.Tests.ps1','./it''s/b.Tests.ps1' -PassThru;") && argv[2].ends_with("{ exit 1 }"), "{argv:?}");
    assert!(p.run_commands(&[], false).is_empty());
    // Pester 3 and 4 run no file with brackets in its name, unless they find it in a folder.
    let run = |tests: &[&str]| p.run_commands(&tests.iter().map(|t| t.to_string()).collect::<Vec<_>>(), false)[0].argv[2].clone();
    assert!(run(&["t/[a].Tests.ps1", "t/b.Tests.ps1", "t/c/d.Tests.ps1", "tt/e.Tests.ps1"]).contains("Invoke-Pester './t','./tt/e.Tests.ps1' -PassThru"));
    assert!(run(&["t/[a]/b.Tests.ps1", "t/`.Tests.ps1", "x\u{2019}s.Tests.ps1"]).contains("Invoke-Pester './t','./x\u{2019}\u{2019}s.Tests.ps1' -PassThru"));
    assert!(run(&["[a].Tests.ps1", "b.Tests.ps1"]).contains("Invoke-Pester './' -PassThru"));
    // It looks into no hidden folder.
    assert!(run(&["[a].Tests.ps1", ".github/b.Tests.ps1"]).contains("Invoke-Pester './','./.github/b.Tests.ps1' -PassThru"));
}

#[test]
fn paths_without_their_extension_mean_the_scripts() {
    for (src, file) in [
        (r#"Import-Module "$PSScriptRoot/../src/Thing""#, "src/Thing.psm1"),
        (r"Import-Module ../src/My.Thing", "src/My.Thing.psd1"),
        (r#"& "$PSScriptRoot\..\build" -Fast"#, "build.ps1"),
        (r"Import-Module ./Thing", "Thing.psm1"),
        (r"Import-Module -Name:../src/Thing.psm1", "src/Thing.psm1"),
    ] {
        assert!(reads(src, file) && !reads(src, "src/Other.psm1"), "{src}: {:?}", used(src));
    }
}

#[test]
fn what_should_looks_at_is_a_file_and_what_it_expects_is_none() {
    for src in [r#""$PSScriptRoot/../lib/a.json" | Should -Exist"#, r"(Join-Path $PSScriptRoot '../lib/a.json') | Should Exist", r#"Should -Exist -ActualValue "$PSScriptRoot/../lib/a.json""#] {
        assert!(reads(src, "lib/a.json"), "{src}: {:?}", used(src));
    }
    assert!(!reads(r"$x | Should -Be 'lib/a.json'", "lib/a.json"));
}

#[test]
fn a_path_may_be_one_name_or_the_current_directory() {
    for src in [
        "Get-ChildItem src -Recurse",
        "Get-ChildItem -Path src",
        "Invoke-ScriptAnalyzer -Path . -Recurse",
        "Invoke-Thing -Path .",
        "Get-ChildItem .. -Filter *.ps1 -Recurse",
        "Get-ChildItem -Filter *.ps1 -Recurse",
        "Get-ChildItem -Filter *.ps1 -Path $PWD",
        "Get-ChildItem (Get-Location) -Recurse",
        "$root = git rev-parse --show-toplevel; Get-ChildItem $root -Recurse",
        "Get-Content \"$(git rev-parse --show-toplevel)/src/a.ps1\"",
        "Get-Content \"$PWD/src/a.ps1\"",
        "git ls-files | ForEach-Object { Get-Content $_ }",
    ] {
        assert!(reads(src, "src/a.ps1"), "{src}: {:?}", used(src));
    }
    for src in ["Get-Content ./data.json", "Get-Content data.json", "$x = Get-Content .\\data.json -Raw", "Use-Thing ./data.json"] {
        assert!(reads(src, "data.json") && !reads(src, "src/a.ps1"), "{src}: {:?}", used(src));
    }
    for src in ["$x.Split('.')", "Describe 'src' { }", "$x -split '.'", "Write-Host '.'", "$x | Should -Be '.'"] {
        assert!(used(src).is_empty(), "{src}: {:?}", used(src));
    }
}

#[test]
fn a_manifest_names_files_beside_it() {
    let src = "@{\n RootModule = 'Thing'\n FormatsToProcess = @('Thing.Format.ps1xml')\n TypesToProcess = 'Thing.Types.ps1xml'\n FunctionsToExport = @('Get-Thing')\n Author = 'Someone'\n}";
    let globs = paths::uses("src/Thing.psd1", src, &|p| escaped(p)).globs;
    let reads = |f: &str| globs.iter().any(|g| glob::matches(g, f));
    for f in ["src/Thing.psm1", "src/Thing.Format.ps1xml", "src/Thing.Types.ps1xml"] {
        assert!(reads(f), "{f}: {globs:?}");
    }
    assert!(!reads("Get-Thing.ps1") && !reads("Someone.ps1"), "{globs:?}");
}

#[test]
fn a_parameter_may_be_something_else_than_its_default() {
    for src in [
        "param([string]$Root = \"$PSScriptRoot/..\")\n Get-Content \"$Root/lib/a.json\"",
        "param(\n [Parameter(Mandatory = $false)]\n [string] $Name,\n $Root = (Split-Path $PSScriptRoot)\n)\n Get-Content (Join-Path $Root 'lib/a.json')",
        "function Get-It($Root = $PSScriptRoot) { Get-Content \"$Root/lib/a.json\" }",
    ] {
        assert!(reads(src, "deep/lib/a.json"), "{src}: {:?}", used(src));
    }
    // What the default is made of is no parameter.
    let src = "$here = \"$PSScriptRoot/../lib\"; function f($x = $here) { Get-Content \"$here/a.json\" }";
    assert!(reads(src, "lib/a.json") && !reads(src, "deep/a.json"), "{:?}", used(src));
}

#[test]
fn a_build_tool_is_found_however_it_is_started() {
    for src in [
        "& 'dotnet' build",
        "Start-Process dotnet -ArgumentList 'build'",
        "Start-Process -FilePath \"dotnet.exe\" -Wait",
        "$tool = 'dotnet'; & $tool test",
        "Invoke-Expression 'dotnet build -c Release'",
        "cmd /c 'npm run build'",
        "terraform plan",
        "docker build .",
    ] {
        assert!(used(src).contains(&"**".to_string()), "{src}: {:?}", used(src));
    }
    assert!(used("Start-Process notepad").is_empty());
}

#[test]
fn comments_quotes_and_dashes_as_powershell_reads_them() {
    for src in [
        "$x = 'a'# it's \"here\n. \"$PSScriptRoot/../lib/a.ps1\"",
        ". \u{201c}$PSScriptRoot/../lib/a.ps1\u{201d}",
        ". (Join-Path $PSScriptRoot \u{2018}../lib/a.ps1\u{2019})",
        ". (Join-Path \u{2013}Path $PSScriptRoot \u{2013}ChildPath ../lib/a.ps1)",
        ". (Join-Path -ChildPath '../lib/a.ps1' -Path $PSScriptRoot)",
        "New-Item -ItemType SymbolicLink -Path $link -Value \"$PSScriptRoot/../lib/a.ps1\"",
        "New-Item -ItemType Junction $link -Target \"$PSScriptRoot/../lib/a.ps1\"",
    ] {
        assert!(reads(src, "lib/a.ps1") && !reads(src, "lib/b.ps1") && !reads(src, "deep/lib/a.ps1"), "{src}: {:?}", used(src));
    }
}

#[test]
fn scripts_that_nest_or_never_close_are_read_in_time() {
    let n = 20_000;
    let strings = (0..40).fold("x".to_string(), |s, _| format!("\"a $({s}) b\""));
    let long = format!(". \"{}x.ps1\"", "a/".repeat(100_000));
    let grows = format!("$a = 'aaaa'\n{}", "$a = $a.Replace('a', 'aaaaaaaaaaaa')\n".repeat(100));
    let sum = format!("$x = 'a'{}", " + 'a/b'".repeat(n));
    for src in [
        long,
        grows,
        sum,
        "$a.b(".repeat(n),
        "a = ".repeat(n),
        strings,
        format!("x {}", "(".repeat(n)),
        "(".repeat(n),
        "x [".repeat(n),
        "${".repeat(n),
        "\"${".repeat(n),
        "@\"".repeat(n),
        "\"$(".repeat(n),
        format!("x {}1{}", "(".repeat(n), ")".repeat(n)),
    ] {
        let start = std::time::Instant::now();
        used(&src);
        assert!(start.elapsed().as_secs() < 5, "{:.20}: {:?}", src, start.elapsed());
    }
    // What is too deep to be read may be anything.
    assert!(used(&format!("x {}1{}", "(".repeat(n), ")".repeat(n))).contains(&"**".to_string()));
}

#[test]
fn what_a_review_found_missing_is_followed() {
    let many = (0..13).map(|n| format!("\"$PSScriptRoot/../src/f{n}.ps1\"")).collect::<Vec<_>>().join(", ");
    let names = (0..13).map(|n| format!("'f{n}'")).collect::<Vec<_>>().join(", ");
    for (src, file) in [
        // `-File` is a switch of `Get-ChildItem`, and no short `-Filter`.
        (r#"Get-ChildItem -Recurse -File "$PSScriptRoot/../src" -Include *.ps1 | % { . $_.FullName }"#, "src/a.ps1"),
        (r#"Get-ChildItem -File "$PSScriptRoot/../src" -Filter *.ps1"#, "src/a.ps1"),
        (&format!("$files = @({many}); foreach ($f in $files) {{ & $f }}"), "src/f3.ps1"),
        (&format!("foreach ($f in {many}) {{ Get-Content $f }}"), "src/f12.ps1"),
        (&format!("foreach ($n in {names}) {{ & \"$PSScriptRoot/../src/$n.ps1\" }}"), "src/f3.ps1"),
        (
            r#"$root = "$PSScriptRoot/../a"; $root = "$PSScriptRoot/../b"; $root = "$PSScriptRoot/../c"; $root = "$PSScriptRoot/../d"; foreach ($n in "x","y","z","w") { $p = Join-Path $root "$n.ps1"; & $p }"#,
            "c/y.ps1",
        ),
        (r#"& ("{0}/../src/a.ps1" -f $PSScriptRoot)"#, "src/a.ps1"),
        (r#"$n = "a"; & ("$PSScriptRoot/../src/{0}.ps1" -f $n)"#, "src/a.ps1"),
        (r#"& ("{0}/../{1}/{2}.ps1" -f $PSScriptRoot, "src", "a")"#, "src/a.ps1"),
        (r#"& (($PSScriptRoot,"..","src","a.ps1") -join "/")"#, "src/a.ps1"),
        (r#"$env:APP = "$PSScriptRoot/../fixtures/c.json"; . ./app.ps1"#, "fixtures/c.json"),
        (r#"$env:PSModulePath = "$PSScriptRoot/../mods;$env:PSModulePath"; Get-Foo"#, "mods/Foo/Foo.psm1"),
        (r#"$script:Tool = Join-Path $PSScriptRoot "../src/a.ps1""#, "src/a.ps1"),
        (r#"$root = $PSScriptRoot; while (-not (Test-Path "$root/.git")) { $root = Split-Path $root }; . "$root/src/a.ps1""#, "src/a.ps1"),
        (r#"& ([string]::Format("{0}/../src/a.ps1", $PSScriptRoot))"#, "src/a.ps1"),
        ("& (\"{0}/../{1}/a.ps1\" -f $PSScriptRoot,\n \"src\")", "src/a.ps1"),
        ("$p = \"{0}/../src/{1}.ps1\" -f\n $PSScriptRoot, \"a\"\ngc $p", "src/a.ps1"),
        (r#"$env:PSModulePath = "$env:PSModulePath;$PSScriptRoot/../mods"; Get-Foo"#, "mods/Foo/Foo.psm1"),
        (r#"$env:PSModulePath += ";$PSScriptRoot/../mods"; Get-Foo"#, "mods/Foo/Foo.psm1"),
        (r#"$env:PSModulePath = "$PSScriptRoot/../mods$([IO.Path]::PathSeparator)$env:PSModulePath"; Get-Foo"#, "mods/Foo/Foo.psm1"),
        (r#"$env:PSModulePath = "$PSScriptRoot/../mods:$env:PSModulePath"; Get-Foo"#, "mods/Foo/Foo.psm1"),
        ("Import-LocalizedData -BindingVariable m", "tests/en-US/x.psd1"),
    ] {
        assert!(reads(src, file) && !reads(src, "other/x.psm1"), "{src}: {:?}", used(src));
    }
}

#[test]
fn a_mirrored_tree_is_followed() {
    for src in [
        r#"$here = Split-Path -Parent $PSCommandPath; $src = $here -replace "tests","src"; . "$src/Helper.ps1""#,
        r#". "$($PSScriptRoot.Replace("tests","src"))/Helper.ps1""#,
        r#"& ($PSCommandPath -replace "tests","src" -replace "Get-A\.Tests","Helper")"#,
        "$p = $PSCommandPath -replace \"tests\",\n \"src\"\n& ($p -replace \"Get-A.Tests\",\"Helper\")",
        r#"$src = $PSScriptRoot -replace "[\\/]tests","/src"; & "$src/Helper.ps1""#,
        r#"$src = $PSScriptRoot -replace "tests",$to; & "$src/Helper.ps1""#,
        r#"& ($PSCommandPath -replace "\\tests\\","\src\" -replace "Get-A\.Tests\.ps1$","Helper.ps1")"#,
    ] {
        let globs = super::paths::uses("tests/unit/Get-A.Tests.ps1", src, &|p| p.to_string()).globs;
        assert!(globs.iter().any(|g| glob::matches(g, "src/unit/Helper.ps1")), "{src}: {globs:?}");
    }
    let src = r#"$root = $PSScriptRoot; while (-not (Test-Path "$root/.git")) { $root = Split-Path $root }; . "$root/src/a.ps1""#;
    let globs = super::paths::uses("m/modules/Foo/tests/unit/x.ps1", src, &|p| p.to_string()).globs;
    assert!(globs.iter().any(|g| glob::matches(g, "src/a.ps1")), "{globs:?}");
}

#[test]
fn a_directory_that_another_script_sets_may_hold_any_script() {
    let any = |src: &str| paths::uses("tests/x.ps1", src, &|p| escaped(p)).any_script;
    for src in [r". ./Common.ps1; Get-ChildItem $SourceDir | % { . $_.FullName }", "& $ScriptPath -Force", "Get-Content $File"] {
        assert!(any(src), "{src}");
    }
    for src in ["param($Dir) Get-ChildItem $Dir", "$d = Get-Thing; Get-ChildItem $d", "Get-Thing $Name", "$x | % { Get-Content $_ }", "Get-Content $env:FILE"] {
        assert!(!any(src), "{src}");
    }
}
