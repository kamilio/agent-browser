use std::env;
use std::process;

use agent_browser::{CommandRunner, MultiTabBrowser, parse_invocation};

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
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
