#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-system-services — SysV init script catalog tool.

use std::process::ExitCode;
use system_services as lib;

fn usage() -> ! {
    eprintln!("usage: sigmaos-system-services <cmd> [args]");
    eprintln!("  list [dir]           catalog init scripts with status");
    eprintln!("  running [dir]        only running scripts");
    eprintln!("  lsb [dir]            scripts with LSB headers");
    eprintln!("  show <name> [dir]    header + status for one script");
    eprintln!("  status <name>        live `service <name> status`");
    eprintln!("  orphans [dir]        status-table entries with no init.d file");
    std::process::exit(2);
}

fn dir_arg(args: &[String], pos: usize) -> std::path::PathBuf {
    args.get(pos)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(lib::init_d_dir)
}

fn print_entry(e: &lib::ScriptEntry) {
    let st = e
        .status
        .map(|s| s.to_string())
        .unwrap_or_else(|| "?".into());
    let lsb = if e.header.has_lsb { "lsb" } else { "-" };
    println!("[{}] {:<20} {:<4} {}", st, e.name, lsb, e.description());
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
    }
    match args[1].as_str() {
        "list" => {
            let entries = lib::catalog(&dir_arg(&args, 2));
            for e in &entries {
                print_entry(e);
            }
            eprintln!("{} scripts", entries.len());
            ExitCode::SUCCESS
        }
        "running" => {
            let entries = lib::catalog(&dir_arg(&args, 2));
            for e in entries
                .iter()
                .filter(|e| e.status == Some(lib::ScriptStatus::Running))
            {
                print_entry(e);
            }
            ExitCode::SUCCESS
        }
        "lsb" => {
            let entries = lib::catalog(&dir_arg(&args, 2));
            for e in entries.iter().filter(|e| e.header.has_lsb) {
                print_entry(e);
            }
            ExitCode::SUCCESS
        }
        "show" if args.len() >= 3 => {
            let dir = dir_arg(&args, 3);
            let entries = lib::catalog(&dir);
            match entries.iter().find(|e| e.name == args[2]) {
                Some(e) => {
                    print_entry(e);
                    println!("  path: {}", e.path.display());
                    if e.header.has_lsb {
                        println!("  provides: {}", e.header.provides.join(" "));
                        println!("  required-start: {}", e.header.required_start.join(" "));
                        println!(
                            "  default-start: {}",
                            e.header
                                .default_start
                                .iter()
                                .map(u8::to_string)
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                    ExitCode::SUCCESS
                }
                None => ExitCode::FAILURE,
            }
        }
        "status" if args.len() == 3 => {
            let out = std::process::Command::new(
                std::env::var("SIGMAOS_SERVICE").unwrap_or_else(|_| "service".into()),
            )
            .args([&args[2], "status"])
            .output();
            match out {
                Ok(o) => {
                    print!("{}", String::from_utf8_lossy(&o.stdout));
                    eprint!("{}", String::from_utf8_lossy(&o.stderr));
                    if o.status.success() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "orphans" => {
            let dir = dir_arg(&args, 2);
            let entries = lib::scan_scripts(&dir);
            let statuses = lib::live_statuses();
            let orph = lib::orphans(&entries, &statuses);
            for o in orph {
                println!("{o}");
            }
            ExitCode::SUCCESS
        }
        _ => usage(),
    }
}
