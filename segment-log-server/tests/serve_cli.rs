//! The serve command line of `segment-log-server` as a process (ADR 0058).
use std::process::Command;

/// Given a directory that does not exist
/// When the server starts read-only with a group byte cap whose frame cap does not fit the 32-bit
/// field of the `Hello` answer
/// Then it exits with status 1, prints the flag and the usage line, and creates nothing
#[test]
fn a_read_only_group_byte_cap_above_the_limit_exits_1_with_the_usage_line() {
    let dir = std::env::temp_dir().join(format!("serve-cli-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_segment-log-server"))
        .args(["--read-only", "--group-byte-cap", "4294967296", "--dir"])
        .arg(&dir)
        .arg("--unix")
        .arg(dir.with_extension("sock"))
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--group-byte-cap"), "{stderr}");
    assert!(stderr.contains("\nusage: segment-log-server"), "{stderr}");
    assert!(!dir.exists(), "the log directory was created");
}
