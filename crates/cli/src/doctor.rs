use std::{io::Write, process::ExitCode};

use anyhow::Result;
use bicuspid_core::{collect::Reader, config::Environment, exec::Tools};

pub fn run(out: &mut impl Write, tools: &Tools, environment: &Environment) -> Result<ExitCode> {
    writeln!(
        out,
        "{}（{} / {}）",
        environment.title(),
        environment.context,
        environment.namespace
    )?;
    let mut failed = false;
    let mut written = Ok(());
    Reader { tools, environment }.diagnose(|check| {
        failed |= check.result.is_err();
        let (mark, text) = match &check.result {
            Ok(text) => ("✓", text),
            Err(text) => ("✗", text),
        };
        if written.is_ok() {
            written = writeln!(out, "{mark} {}: {text}", check.name).and_then(|()| out.flush());
        }
    });
    written?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
