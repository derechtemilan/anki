// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use anki_proto_gen::descriptors_path;
use ankicore_ffi::swift_gen::generate_swift_from_descriptors_file;
use anyhow::bail;
use anyhow::Context;
use anyhow::Result;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut descriptors: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut check: Option<PathBuf> = None;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--descriptors" => {
                idx += 1;
                let val = args.get(idx).context("expected path after --descriptors")?;
                descriptors = Some(PathBuf::from(val));
            }
            "--output" => {
                idx += 1;
                let val = args.get(idx).context("expected path after --output")?;
                output = Some(PathBuf::from(val));
            }
            "--check" => {
                idx += 1;
                let val = args.get(idx).context("expected path after --check")?;
                check = Some(PathBuf::from(val));
            }
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            other => bail!("unknown argument: {other}"),
        }
        idx += 1;
    }

    if output.is_some() && check.is_some() {
        bail!("--output and --check cannot be used together");
    }

    let descriptors_path = descriptors.unwrap_or_else(descriptors_path);
    let generated = generate_swift_from_descriptors_file(&descriptors_path)?;

    if let Some(check_path) = check {
        let existing = fs::read_to_string(&check_path).with_context(|| {
            format!(
                "failed to read existing Swift file at '{}'",
                check_path.display()
            )
        })?;
        if existing != generated {
            eprintln!(
                "ankicore-gen-swift: '{}' is out of date; regenerate with --output '{}'",
                check_path.display(),
                check_path.display()
            );
            process::exit(1);
        }
        return Ok(());
    }

    if let Some(out_path) = output {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(&out_path, generated)
            .with_context(|| format!("failed to write '{}'", out_path.display()))?;
    } else {
        print!("{generated}");
    }

    Ok(())
}

fn print_usage() {
    println!("Usage: ankicore-gen-swift [--descriptors <path>] [--output <path> | --check <path>]");
}
