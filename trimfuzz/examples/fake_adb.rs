//! Stands in for `adb` in tests/android.rs. Like the real one, it is only a client: it sends its arguments to a server, here
//! one in the test, and passes on what comes back. It finds the server the way that adb does.
//!
//! An answer is made of parts: one byte for the kind (1 is output, 2 is errors, 3 is the end with the exit code), the
//! length in four bytes, and the content.
use std::io::{Read, Write};
use std::net::TcpStream;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["be a server"] {
        return std::thread::sleep(std::time::Duration::from_secs(60));
    }
    if std::env::var_os("FAKE_ADB_STARTS_A_SERVER").is_some() {
        start_a_server();
    }
    if let Some(path) = std::env::var_os("FAKE_ADB_LOG") {
        let mut log = std::fs::File::options().create(true).append(true).open(path).expect("the log");
        writeln!(log, "{}", args.join(" ")).expect("the log");
    }
    std::process::exit(match std::env::var("ADB_SERVER_SOCKET") {
        #[cfg(unix)]
        Ok(spec) if spec.starts_with("localfilesystem:") => ask(std::os::unix::net::UnixStream::connect(&spec["localfilesystem:".len()..]), &args),
        _ => {
            let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(5037);
            ask(TcpStream::connect(("127.0.0.1", port)), &args)
        }
    });
}

/// As the real one does when none runs yet.
#[expect(clippy::zombie_processes, reason = "it goes on without us")]
fn start_a_server() {
    let null = std::process::Stdio::null;
    let this = std::env::current_exe().expect("a path");
    std::process::Command::new(this).arg("be a server").stdin(null()).stdout(null()).stderr(null()).spawn().expect("a server");
}

fn ask<S: Read + Write>(server: std::io::Result<S>, args: &[String]) -> i32 {
    let Ok(mut server) = server else {
        // The real one starts a server here. A test can see in the log that it was asked to.
        eprintln!("cannot connect to daemon");
        return i32::from(!["start-server", "kill-server"].contains(&args[0].as_str()));
    };
    // The network it runs in, so that a test can tell it was cut off.
    let network = std::fs::read_link("/proc/self/ns/net").map(|p| p.display().to_string()).unwrap_or_default();
    writeln!(server, "{}", serde_json::json!({ "args": args, "network": network })).expect("the server listens");
    let mut head = [0; 5];
    while server.read_exact(&mut head).is_ok() {
        let mut content = vec![0; u32::from_be_bytes(head[1..].try_into().expect("four bytes")) as usize];
        server.read_exact(&mut content).expect("a whole part");
        match head[0] {
            1 => std::io::stdout().write_all(&content).expect("stdout"),
            2 => std::io::stderr().write_all(&content).expect("stderr"),
            _ => return i32::from(content[0]),
        }
    }
    1
}
