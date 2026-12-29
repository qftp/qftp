use std::env;
use std::path::PathBuf;
use std::process;

mod client;
mod common;
mod net;
mod server;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    match args.first().map(String::as_str) {
        Some("client") => match parse_client_args(&args[1..]) {
            Ok(opts) => {
                if let Err(err) = client::run(opts) {
                    eprintln!("Error: {err}");
                    process::exit(1);
                }
            }
            Err(err) => {
                eprintln!("{err}");
                print_help();
                process::exit(1);
            }
        },
        Some("server") => match parse_server_args(&args[1..]) {
            Ok(opts) => server::run(opts),
            Err(err) => {
                eprintln!("{err}");
                print_help();
                process::exit(1);
            }
        },
        Some("-h" | "--help" | "help") => print_help(),
        _ => {
            print_help();
            process::exit(1);
        }
    }
}

fn parse_client_args(args: &[String]) -> Result<client::ClientOptions, String> {
    let mut commands: Vec<String> = Vec::new();
    let mut parallel_max: usize = 10;
    let mut show_stats = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-c" | "--command" => {
                i += 1;
                let cmd = args
                    .get(i)
                    .ok_or_else(|| "Missing argument for -c/--command".to_string())?;
                commands.push(cmd.clone());
            }
            "--parallel" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "Missing argument for --parallel".to_string())?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| format!("Invalid --parallel value: {raw}"))?;
                if parsed == 0 {
                    return Err("--parallel must be at least 1".to_string());
                }
                parallel_max = parsed;
            }
            "--stats" => {
                show_stats = true;
            }
            other => return Err(format!("Unknown client option: {other}")),
        }
        i += 1;
    }

    let combined = if commands.is_empty() {
        None
    } else {
        Some(commands.join("; "))
    };

    Ok(client::ClientOptions {
        commands: combined,
        parallel_max,
        show_stats,
    })
}

fn parse_server_args(args: &[String]) -> Result<server::ServerOptions, String> {
    let mut bind = format!("0.0.0.0:{}", common::QFTP_PORT);
    let mut cert = "cert.crt".to_string();
    let mut key = "cert.key".to_string();
    let mut dir = PathBuf::from(".");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" => {
                i += 1;
                bind = args
                    .get(i)
                    .ok_or_else(|| "Missing argument for --bind".to_string())?
                    .clone();
            }
            "--cert" => {
                i += 1;
                cert = args
                    .get(i)
                    .ok_or_else(|| "Missing argument for --cert".to_string())?
                    .clone();
            }
            "--key" => {
                i += 1;
                key = args
                    .get(i)
                    .ok_or_else(|| "Missing argument for --key".to_string())?
                    .clone();
            }
            "--dir" => {
                i += 1;
                dir = PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| "Missing argument for --dir".to_string())?,
                );
            }
            other => return Err(format!("Unknown server option: {other}")),
        }
        i += 1;
    }

    Ok(server::ServerOptions {
        bind,
        cert,
        key,
        dir,
    })
}

fn print_help() {
    println!(
        "qftp - QUIC File Transfer Protocol
Usage:
  qftp client [-c <commands>] [--parallel <n>] [--stats]
  qftp server [--bind <addr:port>] [--cert <path>] [--key <path>] [--dir <path>]

<mode>:
  client - run the qftp client (interactive REPL, or non-interactive with -c)
  server - start the qftp server"
    );
}
