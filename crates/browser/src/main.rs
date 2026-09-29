use std::env;
use std::process;

use agent_browser::{CommandRunner, LiveCdpServer, MultiTabBrowser, parse_invocation};

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();

    // Plug-and-play Chromium `--remote-debugging-pipe` mode used by `~/automations` (`Cdp.launch` + `chrome-pipe.sh`)
    if raw_args.iter().any(|a| a == "--remote-debugging-pipe") {
        if let Err(err) = LiveCdpServer::run_remote_debugging_pipe() {
            eprintln!("Error in --remote-debugging-pipe session: {err}");
            process::exit(1);
        }
        return;
    }

    // Plug-and-play Chromium `--remote-debugging-port` mode
    if raw_args
        .iter()
        .any(|a| a.starts_with("--remote-debugging-port"))
    {
        match LiveCdpServer::start() {
            Ok(server) => {
                eprintln!("DevTools listening on {}", server.ws_browser_url());
                println!("DevTools listening on {}", server.ws_browser_url());
                return;
            }
            Err(err) => {
                eprintln!("Error starting CDP server: {err}");
                process::exit(1);
            }
        }
    }

    let effective_args: Vec<String> = if raw_args.is_empty() {
        vec!["--help".to_owned()]
    } else {
        raw_args
    };

    let arg_refs: Vec<&str> = effective_args.iter().map(String::as_str).collect();
    let invocation = match parse_invocation(&arg_refs, None, None) {
        Ok(inv) => inv,
        Err(err) => {
            eprintln!("Error parsing command: {err}");
            process::exit(1);
        }
    };

    let mut browser = MultiTabBrowser::default();
    match CommandRunner::execute(&mut browser, &invocation) {
        Ok(output) => println!("{output}"),
        Err(err) => {
            eprintln!("Error executing {}: {err}", invocation.command);
            process::exit(1);
        }
    }
}
