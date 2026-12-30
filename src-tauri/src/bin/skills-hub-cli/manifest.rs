use super::paths;
use anyhow::{ensure, Context, Result};
use std::{io::Write, path::PathBuf, process::ExitCode};

const COMMAND: &str = "bot-runtime-manifest";

pub(super) fn is_command(args: &[String]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" | "--central" => {
                iter.next();
            }
            "--json" | "--dry-run" => {}
            _ => return arg == COMMAND,
        }
    }
    false
}

pub(super) fn emit(args: &[String]) -> Result<ExitCode> {
    let mut db = None;
    let mut app = None;
    let mut key = None;
    let mut command = false;
    let mut json = false;
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        match arg {
            COMMAND if !command => command = true,
            "--db" if db.is_none() => db = Some(PathBuf::from(iter.next().context("Missing DB")?)),
            "--json" if !json => json = true,
            "--app" if command && app.is_none() => app = iter.next(),
            "--bot" if command && key.is_none() => key = iter.next(),
            _ => anyhow::bail!("Unexpected argument"),
        }
    }
    ensure!(command, "Missing command");
    let manifest = app_lib::core::bot_sync::runtime_manifest(
        paths::resolve_db(db)?,
        app.context("Missing app")?,
        key.context("Missing key")?,
    )?;
    let mut bytes = serde_json::to_vec(&manifest)?;
    bytes.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&bytes)?;
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}
