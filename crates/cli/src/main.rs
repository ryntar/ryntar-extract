//! `ryntar-extract FILE...`: the text of files, on standard output. `ryntar-extract serve`: the same over HTTP.

mod one;
mod serve;

use ryntar_extract::Limits;
use std::process::ExitCode;

const HELP: &str = "ryntar-extract [--meta | --detect | --json] [LIMITS] FILE...
Prints the text of the files; `-` reads standard input.
  --meta           title, author, dates and language in place of the text
  --detect         only the media type
  --json           all of it as JSON, a line for each file; an error, too
  --name NAME      the name of what comes from standard input

ryntar-extract serve [--listen 127.0.0.1:9998] [--workers N] [--max-file 100m] [LIMITS]
Answers as Apache Tika Server does: PUT /tika, /meta, /rmeta, /detect/stream. Each file is read by a process of its own.

Limits of a file, by default --unpacked 256m --text 64m --time 60:
  --memory SIZE    all memory of the process (Linux); 1g with serve, else none
  --unpacked SIZE  what is unpacked out of the file
  --text SIZE      text; what is past it is left out
  --time SECONDS   for the pages of a PDF; with serve for the whole file";

#[derive(Clone)]
struct Options {
    limits: Limits,
    memory: Option<u64>,
    show: one::Show,
    name: Option<String>,
    listen: String,
    workers: usize,
    max_file: u64,
    files: Vec<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (serve, args) = match args.split_first() {
        Some((first, rest)) if first == "serve" => (true, rest),
        _ => (false, &args[..]),
    };
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let o = match options(args, serve) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    if serve {
        return serve::run(o);
    }
    if let Some(m) = o.memory {
        hold(m);
    }
    let mut code = ExitCode::SUCCESS;
    for f in &o.files {
        if let Err(e) = one::show(f, &o) {
            eprintln!("{f}: {e}");
            code = ExitCode::FAILURE;
        }
    }
    code
}

fn options(args: &[String], serve: bool) -> Result<Options, String> {
    let mut o = Options {
        limits: Limits::default(),
        memory: serve.then_some(1 << 30),
        show: one::Show::Text,
        name: None,
        listen: "127.0.0.1:9998".into(),
        workers: std::thread::available_parallelism().map_or(2, |n| n.get()),
        max_file: 100 << 20,
        files: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--meta" if !serve => o.show = one::Show::Meta,
            "--detect" if !serve => o.show = one::Show::Type,
            "--json" if !serve => o.show = one::Show::Json,
            "--name" if !serve => o.name = Some(value()?),
            "--listen" if serve => o.listen = value()?,
            "--workers" if serve => o.workers = size(&value()?)?.clamp(1, 1000) as usize,
            "--max-file" if serve => o.max_file = size(&value()?)?,
            "--memory" => o.memory = Some(size(&value()?)?),
            "--unpacked" => o.limits.unpacked = size(&value()?)?,
            "--text" => o.limits.text = size(&value()?)? as usize,
            "--time" => o.limits.time = std::time::Duration::from_secs(size(&value()?)?),
            "-" => o.files.push(a.clone()),
            _ if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ if serve => return Err(format!("serve takes no file: {a}")),
            _ => o.files.push(a.clone()),
        }
    }
    if !serve && o.files.is_empty() {
        return Err("no file is named".into());
    }
    Ok(o)
}

/// `64m` in bytes.
fn size(s: &str) -> Result<u64, String> {
    let (number, unit) = match s.to_ascii_lowercase().chars().last() {
        Some('k') => (&s[..s.len() - 1], 10),
        Some('m') => (&s[..s.len() - 1], 20),
        Some('g') => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    let n: Option<u64> = number.parse().ok();
    // (no more than fits a signed number, as what counts with it may)
    n.and_then(|n| n.checked_mul(1 << unit))
        .filter(|n| *n < i64::MAX as u64)
        .ok_or(format!("{s} is no size"))
}

/// The process ends when it asks for more memory than this. Only Linux keeps to it.
fn hold(memory: u64) {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
    let maximum = getrlimit(Resource::As).maximum.map_or(memory, |m| m.min(memory));
    let limit = Rlimit {
        current: Some(maximum),
        maximum: Some(maximum),
    };
    if let Err(e) = setrlimit(Resource::As, limit) {
        if cfg!(target_os = "linux") {
            eprintln!("the limit of memory is not set: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_options() {
        assert_eq!([size("12"), size("2k"), size("3M")], [Ok(12), Ok(2048), Ok(3 << 20)]);
        for s in ["", "m", "-1", "99999999999g", "1 m"] {
            assert!(size(s).is_err(), "{s}");
        }
        let of = |a: &[&str], serve| options(&a.iter().map(|a| a.to_string()).collect::<Vec<_>>(), serve);
        assert_eq!(of(&["--text", "5", "a"], false).map(|o| o.limits.text), Ok(5));
        for (a, serve) in [
            (&["--text"][..], false),
            (&["--listen", "x", "a"], false),
            (&["a"], true),
            (&[], false),
        ] {
            assert!(of(a, serve).is_err());
        }
    }
}
