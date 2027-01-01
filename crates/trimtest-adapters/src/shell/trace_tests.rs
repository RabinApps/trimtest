use super::*;

fn repo(root: &Path) -> Repo {
    Repo {
        root: root.to_path_buf(),
        git: vec![root.join(".git")],
        top: None,
        framework: None,
        own: root.join(".trimtest"),
        builds: BTreeSet::from(["mytool".to_string()]),
        began: SystemTime::now(),
        started: SystemTime::now(),
    }
}

/// What a trace says, with `ROOT` for the folder of the repository.
fn seen(trace: &str) -> Result<Accesses, String> {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    for (p, c) in [("a.sh", ""), ("lib/b.sh", ""), ("lib/c.sh", ""), ("mytool", "")] {
        std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
        std::fs::write(root.join(p), c).unwrap();
    }
    let trace = trace.trim_start().replace("ROOT", root.to_str().unwrap());
    Reader::new(&repo(&root)).read(&trace)
}

fn files(trace: &str) -> Vec<String> {
    seen(trace).unwrap().files.into_iter().collect()
}

#[test]
fn a_call_is_split_into_its_arguments() {
    let c = Call::parse(r#"openat(AT_FDCWD</a, (b>, "x\"), y", O_RDONLY|O_CLOEXEC) = 3</a, (b/x>"#).unwrap();
    assert_eq!((c.name, c.args, c.result), ("openat", vec!["AT_FDCWD</a, (b>", r#""x\"), y""#, "O_RDONLY|O_CLOEXEC"], "3</a, (b/x>"));
    let c = Call::parse(r#"newfstatat(3</a>, "b", {st_mode=S_IFREG|0644, st_size=3, ...}, 0) = 0"#).unwrap();
    assert_eq!((c.args.len(), c.ok()), (4, true));
    assert!(Call::parse(r#"stat("a", 0x1) = -1 ENOENT (No such file or directory)"#).unwrap().absent());
    assert!(!Call::parse(r#"stat("a", 0x1) = -1 EACCES (Permission denied)"#).unwrap().absent());
    assert_eq!(Call::parse("open(\"a"), None);
}

#[test]
fn escaped_names_are_read() {
    assert_eq!(text(r#""a\tb\"\\ \303\251\0""#).unwrap(), "a\tb\"\\ é\0");
    assert_eq!(text(r#""\1772""#).unwrap(), "\u{7f}2");
    assert_eq!(descriptor("3</a b/c>").unwrap(), Path::new("/a b/c"));
    assert_eq!(descriptor("3<pipe:[12]>"), None);
}

#[test]
fn each_process_has_its_own_folder_and_threads_share_one() {
    let trace = r#"
10 execve("/bin/sh", ["sh"], 0x1 /* 3 vars */) = 0
10 clone(child_stack=NULL, flags=SIGCHLD) = 11
11 chdir("lib") = 0
11 openat(AT_FDCWD<ROOT/lib>, "b.sh", O_RDONLY) = 3<ROOT/lib/b.sh>
11 clone3({flags=CLONE_VM|CLONE_FS|CLONE_THREAD}, 88) = 12
12 chdir("..") = 0
11 access("a.sh", R_OK) = 0
10 access("c.sh", R_OK) = -1 ENOENT (No such file or directory)
10 +++ exited with 0 +++
"#;
    let seen = seen(trace).unwrap();
    assert_eq!(seen.files, BTreeSet::from(["a.sh".to_string(), "lib/b.sh".to_string()]));
    assert_eq!(seen.absent, BTreeSet::from(["c.sh".to_string()]));
}

#[test]
fn a_child_may_run_before_its_start_is_reported() {
    let trace = r#"
10 chdir("lib") = 0
10 vfork( <unfinished ...>
11 access("b.sh", R_OK) = 0
11 +++ exited with 0 +++
10 <... vfork resumed>) = 11
10 chdir("..") = 0
10 vfork() = 11
11 access("a.sh", R_OK) = 0
"#;
    assert_eq!(files(trace), ["a.sh", "lib/b.sh"]);
    // Two are on the way: a child has to say itself where it is.
    let two = r#"
10 clone(child_stack=NULL, flags=CLONE_VM|CLONE_FS|CLONE_THREAD) = 11
10 clone(child_stack=NULL, flags=SIGCHLD <unfinished ...>
11 clone(child_stack=NULL, flags=SIGCHLD <unfinished ...>
12 openat(AT_FDCWD<ROOT/lib>, "b.sh", O_RDONLY) = 3<ROOT/lib/b.sh>
"#;
    assert_eq!(files(two), ["lib/b.sh"]);
    assert!(seen(&two.replace("openat(AT_FDCWD<ROOT/lib>, \"b.sh\", O_RDONLY) = 3<ROOT/lib/b.sh>", "access(\"b.sh\", R_OK) = 0")).unwrap_err().contains("in which folder"));
}

#[test]
fn interrupted_calls_are_joined() {
    let trace = r#"
10 clone(child_stack=NULL, flags=SIGCHLD) = 11
10 openat(AT_FDCWD<ROOT>, "a.sh", O_RDONLY <unfinished ...>
11 access("lib/b.sh", R_OK) = 0
10 <... openat resumed>) = 3<ROOT/a.sh>
11 openat(AT_FDCWD<ROOT>, "lib/c.sh", O_RDONLY <unfinished ...>
11 --- SIGKILL {si_signo=SIGKILL} ---
11 +++ killed by SIGKILL +++
"#;
    assert_eq!(files(trace), ["a.sh", "lib/b.sh"]);
}

#[test]
fn what_the_test_made_does_not_count() {
    let trace = r#"
10 mkdir("out", 0777) = 0
10 openat(AT_FDCWD<ROOT>, "out/x", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 3<ROOT/out/x>
10 openat(AT_FDCWD<ROOT>, "out/x", O_RDONLY) = 3<ROOT/out/x>
10 symlink("../lib/b.sh", "out/link") = 0
10 openat(AT_FDCWD<ROOT>, "out/link", O_RDONLY) = 3<ROOT/lib/b.sh>
10 rename("out", "moved") = 0
10 access("moved/link", R_OK) = 0
10 getdents64(3<ROOT/moved>, 0x1 /* 3 entries */, 32768) = 72
10 getdents64(3<ROOT/lib>, 0x1 /* 3 entries */, 32768) = 72
"#;
    let seen = seen(trace).unwrap();
    assert_eq!(seen.files, BTreeSet::from(["lib/b.sh".to_string()]));
    assert_eq!(seen.listed, BTreeSet::from(["lib".to_string()]));
    // A file of the repository that is written anew is still one of its files.
    assert_eq!(files("10 openat(AT_FDCWD<ROOT>, \"a.sh\", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 3<ROOT/a.sh>\n"), ["a.sh"]);
}

#[test]
fn where_the_calls_do_not_tell_every_file_counts() {
    let why = |trace: &str| seen(trace).unwrap().every.unwrap_or_default();
    assert!(why("10 openat(AT_FDCWD<ROOT>, \".git/index\", O_RDONLY) = 3<ROOT/.git/index>\n").contains("git"));
    assert_eq!(why("10 openat(AT_FDCWD<ROOT>, \".git/HEAD\", O_RDONLY) = 3<ROOT/.git/HEAD>\n"), "");
    assert!(why("10 execve(\"/opt/mytool\", [\"mytool\"], 0x1) = 0\n").contains("built from the repository"));
    assert_eq!(why("10 execve(\"mytool\", [\"mytool\"], 0x1) = 0\n"), "");
    assert!(why("10 connect(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(8080), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = 0\n").contains("running before"));
    // A test asks for its server until that is there.
    let early = "10 connect(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(8080), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = -1 EINPROGRESS (Operation now in progress)\n10 bind(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(8080), sin_addr=inet_addr(\"0.0.0.0\")}, 16) = 0\n";
    assert_eq!(why(early), "");
    let own = "10 bind(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(8080), sin_addr=inet_addr(\"0.0.0.0\")}, 16) = 0\n10 connect(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(8080), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = 0\n";
    assert_eq!(why(own), "");
    assert!(why("10 connect(3<UNIX-STREAM:[1]>, {sa_family=AF_UNIX, sun_path=\"/run/app.sock\"}, 20) = 0\n").contains("/run/app.sock"));
    let user = |name: &str| why(&format!("10 connect(3<UNIX-STREAM:[1]>, {{sa_family=AF_UNIX, sun_path=\"/run/user/1000/{name}\"}}, 20) = 0\n"));
    assert!(user("docker.sock").contains("running before"));
    assert_eq!(user("bus"), "");
    // A server that asked for any port.
    let any = "10 getsockname(3<TCP:[1]>, {sa_family=AF_INET, sin_port=htons(4321), sin_addr=inet_addr(\"127.0.0.1\")}, [128 => 16]) = 0\n10 connect(4<TCP:[2]>, {sa_family=AF_INET, sin_port=htons(4321), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = 0\n";
    assert_eq!(why(any), "");
    assert!(why("10 openat(AT_FDCWD<ROOT>, \".git/modules/sub/index\", O_RDONLY) = 3<ROOT/.git/modules/sub/index>\n").contains("git"));
    assert_eq!(why("10 connect(3<UNIX-STREAM:[1]>, {sa_family=AF_UNIX, sun_path=\"/run/app.sock\"}, 20) = -1 ENOENT (No such file or directory)\n"), "");
}

#[test]
fn a_trace_with_gaps_is_refused() {
    assert!(seen("10 chroot(\"/x\") = 0\n").is_err());
    assert!(seen("10 open_by_handle_at(3</>, {handle_bytes=8}, O_RDONLY) = 4</x>\n").is_err());
    assert!(seen("10 garbage\n").is_err());
    assert!(!ended("10 access(\"a\", R_OK) = 0\n"));
    assert!(!ended("10 access(\"a\", R_OK) = 0\n11 +++ exited with 0 +++\n10 +++ exit"));
    assert!(!ended("10 +++ superseded by execve in pid 11 +++\n10 execve(\"/x\", [], 0x1) = 0\n"));
    assert!(ended("10 access(\"a\", R_OK) = 0\n10 +++ killed by SIGKILL +++\n"));
}
