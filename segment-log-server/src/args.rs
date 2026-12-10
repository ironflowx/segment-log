//! The command line in ADR 0058. Every `Options` field has a flag; omitted flags keep api.md's defaults.

use segment_log_core::Options;
use std::path::PathBuf;
use std::time::Duration;

pub const USAGE: &str = "usage: segment-log-server --dir <path> (--unix <socket-path> | \
--vsock-port <port>) [--linger-us <n>] [--group-byte-cap <n>] [--roll-bytes <n>] [--queue-capacity <n>] \
[--pending-byte-budget <n>] [--max-connections <n>] [--read-only]";

/// Above this, twice the cap does not fit 32 bits. A writable open refuses much less (api.md,
/// Option validation), but `--read-only` gives the core no options to check.
const GROUP_BYTE_CAP_LIMIT: usize = (1 << 31) - 1;

/// Where the server listens: exactly one transport per process (ADR 0058).
pub enum Listen {
    Unix(PathBuf),
    Vsock(u32),
}

pub struct Config {
    pub dir: PathBuf,
    pub listen: Listen,
    pub options: Options,
    pub max_connections: usize,
    /// Serve a sealed log through LogReader, writing nothing (ADR 0060).
    pub read_only: bool,
}

pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Config, String> {
    let (mut dir, mut unix, mut vsock) = (None, None, None);
    let mut options = Options::default();
    let mut max_connections = 64;
    let mut read_only = false;
    while let Some(flag) = args.next() {
        if flag == "--read-only" {
            read_only = true;
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| format!("{flag}: not a number: {value}"))
        };
        let size = || number().map(|n| n as usize);
        match flag.as_str() {
            "--dir" => dir = Some(PathBuf::from(&value)),
            "--unix" => unix = Some(PathBuf::from(&value)),
            "--vsock-port" => {
                vsock = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("{flag}: not a port: {value}"))?,
                )
            }
            "--linger-us" => options.linger = Duration::from_micros(number()?),
            "--group-byte-cap" => options.group_byte_cap = size()?,
            "--roll-bytes" => options.roll_bytes = number()?,
            "--queue-capacity" => options.queue_capacity = size()?,
            "--pending-byte-budget" => options.pending_byte_budget = size()?,
            "--max-connections" => max_connections = size()?,
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if options.group_byte_cap > GROUP_BYTE_CAP_LIMIT {
        return Err(format!(
            "--group-byte-cap: at most {GROUP_BYTE_CAP_LIMIT}: {}",
            options.group_byte_cap
        ));
    }
    if max_connections == 0 {
        return Err("--max-connections: at least 1: 0".into());
    }
    let listen = match (unix, vsock) {
        (Some(path), None) => Listen::Unix(path),
        (None, Some(port)) => Listen::Vsock(port),
        _ => return Err("give exactly one of --unix or --vsock-port".into()),
    };
    Ok(Config {
        dir: dir.ok_or("--dir is required")?,
        listen,
        options,
        max_connections,
        read_only,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn flags_override_the_defaults_and_the_rest_keep_them() {
        let config = parse(args(&[
            "--dir",
            "d",
            "--unix",
            "s",
            "--linger-us",
            "250",
            "--group-byte-cap",
            "4096",
        ]))
        .unwrap();
        assert_eq!(config.options.linger, Duration::from_micros(250));
        assert_eq!(config.options.group_byte_cap, 4096);
        assert_eq!(
            config.options.queue_capacity,
            Options::default().queue_capacity
        );
        assert_eq!(config.max_connections, 64);
        assert!(!config.read_only);
    }

    #[test]
    fn read_only_takes_no_value() {
        let config = parse(args(&["--dir", "d", "--read-only", "--unix", "s"])).unwrap();
        assert!(config.read_only);
        assert!(matches!(config.listen, Listen::Unix(_)));
    }

    #[test]
    fn missing_or_unknown_flags_are_errors() {
        assert!(parse(args(&["--unix", "s"])).is_err());
        assert!(parse(args(&["--dir", "d"])).is_err());
        assert!(parse(args(&["--dir", "d", "--unix", "s", "--bogus", "1"])).is_err());
        assert!(parse(args(&["--dir", "d", "--unix", "s", "--roll-bytes", "x"])).is_err());
        assert!(parse(args(&["--dir"])).is_err());
    }

    /// Given a command line that serves, with or without `--read-only`
    /// When `--max-connections` is 0 or `--group-byte-cap` is 2 GiB
    /// Then it is refused, and the error names the flag
    /// When `--max-connections` is 1 or `--group-byte-cap` is one byte less than 2 GiB
    /// Then it is taken
    /// Cases: SERVER-FLAGS
    #[test]
    fn a_cap_that_cannot_serve_is_an_error() {
        let serve = ["--dir", "d", "--unix", "s"];
        for mode in [&[][..], &["--read-only"]] {
            let with = |flag, value| parse(args(&[&serve, mode, &[flag, value]].concat()));
            for (flag, refused, taken) in [
                ("--max-connections", "0", "1"),
                ("--group-byte-cap", "2147483648", "2147483647"),
            ] {
                let error = with(flag, refused).err().unwrap();
                assert!(error.starts_with(flag), "{error}");
                assert!(with(flag, taken).is_ok(), "{flag} {taken}");
            }
        }
    }

    #[test]
    fn exactly_one_transport() {
        let config = parse(args(&["--dir", "d", "--vsock-port", "5000"])).unwrap();
        assert!(matches!(config.listen, Listen::Vsock(5000)));
        assert!(parse(args(&["--dir", "d", "--unix", "s", "--vsock-port", "1"])).is_err());
        assert!(parse(args(&["--dir", "d", "--vsock-port", "-1"])).is_err());
    }
}
