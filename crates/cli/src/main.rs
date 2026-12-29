//! `ryntar-extract FILE...`: the text of files, on standard output.

use std::process::ExitCode;

const HELP: &str = "ryntar-extract [--meta | --detect] FILE...
Prints the text of the files; `-` reads standard input.
  --meta     title, author, dates and language in place of the text
  --detect   only the media type";

fn main() -> ExitCode {
    let (mut meta, mut detect, mut files) = (false, false, Vec::new());
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--meta" => meta = true,
            "--detect" => detect = true,
            "--help" | "-h" => {
                println!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "--version" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            o if o.starts_with("--") => {
                eprintln!("unknown option {o}\n{HELP}");
                return ExitCode::from(2);
            }
            _ => files.push(a),
        }
    }
    if files.is_empty() {
        eprintln!("{HELP}");
        return ExitCode::from(2);
    }
    let mut code = ExitCode::SUCCESS;
    for f in files {
        if let Err(e) = one(&f, meta, detect) {
            eprintln!("{f}: {e}");
            code = ExitCode::FAILURE;
        }
    }
    code
}

fn one(name: &str, meta: bool, detect: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    let mut file = Vec::new();
    match name {
        "-" => std::io::stdin().read_to_end(&mut file)?,
        _ => std::fs::File::open(name)?.read_to_end(&mut file)?,
    };
    let mut out = std::io::stdout().lock();
    if detect {
        writeln!(out, "{}", ryntar_extract::detect(&file, Some(name)))?;
        return Ok(());
    }
    let d = ryntar_extract::extract_named(&file, Some(name), &Default::default())?;
    if !meta {
        writeln!(out, "{}", d.text.trim_end())?;
        return Ok(());
    }
    for (k, v) in [
        ("content_type", Some(&d.content_type)),
        ("title", d.title.as_ref()),
        ("author", d.author.as_ref()),
        ("keywords", d.keywords.as_ref()),
        ("description", d.description.as_ref()),
        ("created", d.created.as_ref()),
        ("modified", d.modified.as_ref()),
        ("language", d.language.as_ref()),
    ] {
        if let Some(v) = v {
            writeln!(out, "{k}: {v}")?;
        }
    }
    Ok(())
}
