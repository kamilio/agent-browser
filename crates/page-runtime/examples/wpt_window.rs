//! Run standalone upstream .any.js (window variant) and .window.js tests offline:
//! cargo run --example wpt_window -- tmp/wpt tmp/wpt/url/urlsearchparams*.any.js
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::{env, error::Error, fs, path::Path, time::Duration};

fn run(root: &Path, harness: &str, path: &Path) -> Result<bool, Box<dyn Error>> {
    let name = path.strip_prefix(root)?.to_str().ok_or("non-UTF8 path")?;
    let window = name
        .strip_suffix(".any.js")
        .map(|s| format!("{s}.any.html"))
        .or_else(|| {
            name.strip_suffix(".window.js")
                .map(|s| format!("{s}.window.html"))
        })
        .ok_or("expected .any.js or .window.js")?;
    let source = fs::read_to_string(path)?;
    if source
        .lines()
        .any(|line| line.trim_start().starts_with("// META:"))
    {
        return Err("test metadata requires the WPT server".into());
    }
    let timeout = Duration::from_secs(10);
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 64 << 20,
            stack_bytes: 2 << 20,
            source_bytes: 4 << 20,
        },
        "<!doctype html><title>Web Platform Test</title><body></body>",
        &format!("http://web-platform.test/{window}"),
        None,
        timeout,
        |page| {
            page.evaluate(harness, "/resources/testharness.js", timeout)?;
            page.evaluate(r#"setup({output:false});
                add_completion_callback((tests, status) => {
                    globalThis.__wptOK = status.status === 0 && tests.length > 0 && tests.every(t => t.status === 0);
                    globalThis.__wptResults = JSON.stringify({total:tests.length, harness:status.message,
                        status:status.status, failures:tests.filter(t => t.status !== 0).map(t => [t.name,t.message])});
                });"#, "report.js", timeout)?;
            page.evaluate(&source, name, timeout)
        },
    )?;
    for _ in 0..100 {
        if page.evaluate_to_string("typeof __wptResults", "report.js", timeout)? == "string" {
            println!(
                "{window}: {}",
                page.evaluate_to_string("__wptResults", "report.js", timeout)?
            );
            return Ok(page.evaluate_to_string("String(__wptOK)", "report.js", timeout)? == "true");
        }
        page.advance_timers(Duration::from_millis(100), timeout)?;
    }
    Err("test harness did not complete".into())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let root = args.next().ok_or("usage: wpt_window WPT_ROOT TEST...")?;
    let root = Path::new(&root);
    let harness = fs::read_to_string(root.join("resources/testharness.js"))?;
    let mut paths = args.peekable();
    paths.peek().ok_or("no tests specified")?;
    let mut ok = true;
    for path in paths {
        match run(root, &harness, Path::new(&path)) {
            Ok(pass) => ok &= pass,
            Err(e) => {
                eprintln!("{}: {e}", Path::new(&path).display());
                ok = false;
            }
        }
    }
    if !ok {
        return Err("WPT failures".into());
    }
    Ok(())
}
