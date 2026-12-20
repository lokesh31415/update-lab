// SPDX-License-Identifier: GPL-3.0-or-later
//! `manifest update-keygen ...` and `manifest update-manifest ...`, the same
//! code as FerroSchem's `cargo xtask update-keygen|update-manifest`.

mod update_release;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let rest = args.get(2..).unwrap_or(&[]);
    match args.get(1).map(String::as_str) {
        Some("update-keygen") => update_release::run_keygen(rest),
        Some("update-manifest") => update_release::run_manifest(rest),
        _ => {
            eprintln!("usage: manifest <update-keygen|update-manifest> [options]");
            ExitCode::FAILURE
        }
    }
}
