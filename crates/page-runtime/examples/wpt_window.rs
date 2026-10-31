//! Run upstream classic window scripts offline, with optional static fetch fixtures:
//! cargo run --example wpt_window -- tmp/wpt --resource url/resources/IdnaTestV2.json tmp/wpt/url/IdnaTestV2.any.js
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::{env, error::Error, fs, path::Path, time::Duration};

const REPORT: &str = r#"setup({output:false});
    add_completion_callback((tests, status) => {
        globalThis.__wptOK = status.status === 0 && tests.length > 0 && tests.every(t => t.status === 0);
        globalThis.__wptResults = JSON.stringify({total:tests.length, harness:status.message,
            status:status.status, failures:tests.filter(t => t.status !== 0).map(t => [t.name,t.message])});
    });"#;

fn static_file(root: &Path, path: &Path) -> Result<String, Box<dyn Error>> {
    let file = path.canonicalize()?;
    file.strip_prefix(root)?;
    if file
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains(".sub.") || n.ends_with(".py"))
        || file
            .with_file_name(format!(
                "{}.headers",
                file.file_name().unwrap().to_string_lossy()
            ))
            .exists()
    {
        return Err(format!("{} needs the WPT HTTP server", path.display()).into());
    }
    Ok(fs::read_to_string(file)?)
}

fn run(
    root: &Path,
    harness: &str,
    resources: &[(String, String)],
    path: &Path,
) -> Result<bool, Box<dyn Error>> {
    let path = path.canonicalize()?;
    let name = path.strip_prefix(root)?.to_str().ok_or("non-UTF8 path")?;
    let window = name
        .strip_suffix(".js")
        .filter(|s| s.ends_with(".any") || s.ends_with(".window"))
        .map(|s| format!("{s}.html"))
        .ok_or("expected .any.js or .window.js")?;
    let source = static_file(root, &path)?;
    let mut timeout = Duration::from_secs(10);
    let mut variants = Vec::new();
    let mut scripts = Vec::new();
    let mut title = None;
    for line in source.lines() {
        let Some(meta) = line
            .strip_prefix("//")
            .and_then(|s| s.trim_start().strip_prefix("META:"))
        else {
            break;
        };
        match meta.trim().split_once('=') {
            Some(("global", globals)) if globals.split(',').any(|g| g.trim() == "window") => {}
            Some(("title", text)) => title = Some(text),
            Some(("timeout", "long")) => timeout = Duration::from_secs(60),
            Some(("variant", v)) if v.is_empty() || v.starts_with(['?', '#']) => variants.push(v),
            Some(("script", src))
                if !src.contains([':', '?', '#', '%', '\\']) && !src.starts_with("//") =>
            {
                let file = if let Some(abs) = src.strip_prefix('/') {
                    root.join(abs)
                } else {
                    path.parent().unwrap().join(src)
                };
                scripts.push((src, static_file(root, &file)?));
            }
            _ => return Err(format!("unsupported window metadata: {meta}").into()),
        }
    }
    if variants.is_empty() {
        variants.push("");
    }
    let mut html = String::from("<!doctype html><meta charset=utf-8>");
    if let Some(title) = title {
        html.push_str(&format!(
            "<title>{}</title>",
            title.replace('&', "&amp;").replace('<', "&lt;")
        ));
    }
    if timeout.as_secs() == 60 {
        html.push_str("<meta name=timeout content=long>");
    }
    if name.ends_with(".any.js") {
        html.push_str("<script>self.GLOBAL={isWindow:()=>true,isWorker:()=>false,isShadowRealm:()=>false}</script>");
    }
    html.push_str("<script src='/resources/testharness.js'></script><script src='/resources/testharnessreport.js'></script>");
    for (src, _) in &scripts {
        html.push_str(&format!(
            "<script src=\"{}\"></script>",
            src.replace('&', "&amp;").replace('"', "&quot;")
        ));
    }
    html.push_str(&format!(
        "<div id=log></div><script src=\"/{}\"></script>",
        name.replace('&', "&amp;").replace('"', "&quot;")
    ));
    let mut ok = true;
    for variant in variants {
        let url = format!("{window}{variant}");
        let mut page = PageRuntime::load_html_with_setup(
            Limits {
                memory_bytes: 64 << 20,
                stack_bytes: 2 << 20,
                source_bytes: 4 << 20,
            },
            &html,
            &format!("http://web-platform.test/{url}"),
            None,
            timeout,
            |page| {
                page.register_module("/resources/testharness.js", harness)?;
                page.register_module("/resources/testharnessreport.js", REPORT)?;
                for (src, code) in &scripts {
                    page.register_module(src, code)?;
                }
                for (src, body) in resources {
                    page.register_virtual_response(src, 200, body)?;
                }
                page.register_module(&format!("/{name}"), &source)
            },
        )?;
        let mut elapsed = Duration::ZERO;
        loop {
            if page.evaluate_to_string("typeof __wptResults", "report.js", timeout)? == "string" {
                println!(
                    "{url}: {}",
                    page.evaluate_to_string("__wptResults", "report.js", timeout)?
                );
                ok &= page.evaluate_to_string("String(__wptOK)", "report.js", timeout)? == "true";
                break;
            }
            if elapsed >= timeout {
                eprintln!("{url}: test harness did not complete");
                ok = false;
                break;
            }
            let step = Duration::from_millis(100);
            page.advance_timers(step, timeout)?;
            elapsed += step;
        }
    }
    Ok(ok)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let root = Path::new(
        &args
            .next()
            .ok_or("usage: wpt_window WPT_ROOT [--resource ROOT_RELATIVE_PATH] TEST...")?,
    )
    .canonicalize()?;
    let harness = fs::read_to_string(root.join("resources/testharness.js"))?;
    let mut resources = Vec::new();
    let mut paths = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--resource" {
            let name = args.next().ok_or("missing resource path")?;
            let body = static_file(&root, &root.join(&name))?;
            resources.push((format!("/{name}"), body));
        } else {
            paths.push(arg)
        }
    }
    if paths.is_empty() {
        return Err("no tests specified".into());
    }
    let mut ok = true;
    for path in paths {
        match run(&root, &harness, &resources, Path::new(&path)) {
            Ok(pass) => ok &= pass,
            Err(e) => {
                eprintln!("{path}: {e}");
                ok = false;
            }
        }
    }
    if !ok {
        return Err("WPT failures".into());
    }
    Ok(())
}
