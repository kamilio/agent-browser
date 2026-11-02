//! Run upstream static HTML testharness pages, HTML crashtests and classic window scripts offline, with optional static fetch fixtures (including ?pipe=status(404)):
//! cargo run --example wpt_window -- tmp/wpt --resource url/resources/IdnaTestV2.json tmp/wpt/url/IdnaTestV2.any.js
use agent_browser_dom::html::parse_html_document_with_scripts;
use agent_browser_page_runtime::{DocumentQueries, Limits, PageRuntime};
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const REPORT: &str = r#"setup({output:false});
    add_completion_callback((tests, status) => {
        globalThis.__wptOK = status.status === 0 && tests.length > 0 && tests.every(t => t.status === 0);
        globalThis.__wptResults = JSON.stringify({total:tests.length, harness:status.message,
            status:status.status, failures:tests.filter(t => t.status !== 0).map(t => [t.name,t.message])});
    });"#;

// Match wptserve's guess_content_type for static resources (tools/wptserve/wptserve/constants.py).
fn static_content_type(path: &str) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
    {
        "json" => "application/json",
        "wasm" => "application/wasm",
        "xht" | "xhtm" | "xhtml" => "application/xhtml+xml",
        "xml" => "application/xml",
        "xpi" => "application/x-xpinstall",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "oga" => "audio/ogg",
        "weba" => "audio/webm",
        "wav" => "audio/x-wav",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "jxl" => "image/jxl",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "manifest" => "text/cache-manifest",
        "css" => "text/css",
        "event_stream" => "text/event-stream",
        "htm" | "html" => "text/html",
        "js" | "mjs" => "text/javascript",
        "txt" | "md" => "text/plain",
        "vtt" => "text/vtt",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

fn static_path(root: &Path, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let file = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.strip_prefix(root)?;
    if file
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains(".sub.") || n.ends_with(".py") || n.ends_with(".asis"))
        || sidecar(&file, ".sub.headers").exists()
        || file.with_file_name("__dir__.sub.headers").exists()
    {
        return Err(format!("{} needs the WPT HTTP server", path.display()).into());
    }
    Ok(file)
}

fn sidecar(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

// Entry documents and META scripts are installed directly, without a response.
fn static_file(root: &Path, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let file = static_path(root, path)?;
    if file.with_file_name("__dir__.headers").exists() || sidecar(&file, ".headers").exists() {
        return Err(format!("{} needs the WPT HTTP server", file.display()).into());
    }
    Ok(file)
}

struct Resource {
    url: String,
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

fn static_resource(
    root: &Path,
    path: &Path,
    url: &str,
    status: u16,
) -> Result<Resource, Box<dyn Error>> {
    let file = static_path(root, path)?;
    let mut content_type = None;
    // wptserve reads only the adjacent directory header file, then the file's own headers.
    for headers in [
        file.with_file_name("__dir__.headers"),
        sidecar(&file, ".headers"),
    ] {
        if !headers.try_exists()? {
            continue;
        }
        let headers = headers.canonicalize()?;
        headers.strip_prefix(root)?;
        for line in fs::read_to_string(&headers)?
            .lines()
            .filter(|line| !line.is_empty())
        {
            let Some((name, value)) = line.split_once(':') else {
                return Err(format!("Malformed header in {}", headers.display()).into());
            };
            let value = value.trim();
            if !name.trim().eq_ignore_ascii_case("content-type")
                || content_type.is_some()
                || value.is_empty()
                || !value.bytes().all(|b| b == b'\t' || (32..127).contains(&b))
            {
                return Err(format!("{} needs the WPT HTTP server", headers.display()).into());
            }
            content_type = Some(value.to_owned());
        }
    }
    Ok(Resource {
        url: url.to_owned(),
        status,
        content_type: content_type
            .unwrap_or_else(|| static_content_type(file.to_str().unwrap_or("")).into()),
        body: fs::read(file)?,
    })
}

// wptserve uses the last nonempty pipe query value. A lone status() changes
// only the status code; other pipelines still require the HTTP server.
fn static_request(url: &str) -> Result<(&str, u16), Box<dyn Error>> {
    let url = url.split('#').next().unwrap_or(url);
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let pipe = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, value)| key == "pipe" && !value.is_empty())
        .map(|(_, value)| value)
        .last();
    let Some(pipe) = pipe else {
        return Ok((path, 200));
    };
    let status = pipe
        .strip_prefix("status(")
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|status| (200..=599).contains(status))
        .ok_or_else(|| format!("response pipeline needs the WPT HTTP server: {url}"))?;
    Ok((path, status))
}

// A crash pass requires painting every dependency. Linked sheets may themselves
// reference fonts or images that the offline rasterizer cannot load.
fn check_paint_resources(tree: &agent_browser_dom::DocumentTree) -> Result<(), Box<dyn Error>> {
    if let Some(id) = DocumentQueries::query_selector(
        tree,
        tree.root(),
        "link[rel~=stylesheet i][href], img[src]:not([src^='data:']):not([src='']), img[srcset], source[srcset]",
    )? {
        let node = tree.get(id)?;
        let src = node
            .get_attribute("href")
            .or(node.get_attribute("srcset"))
            .or(node.get_attribute("src"))
            .unwrap_or("");
        return Err(format!(
            "offline rasterizer cannot load {} resource: {src}",
            node.tag_name
        )
        .into());
    }
    for id in DocumentQueries::get_elements_by_tag_name(tree, tree.root(), "style")? {
        if let Some(sheet) =
            agent_browser_layout::parse_css_imports(&tree.child_text_content(id)?).first()
        {
            return Err(format!("offline rasterizer cannot load @import: {}", sheet.url).into());
        }
    }
    Ok(())
}

fn run(
    root: &Path,
    harness: &str,
    resources: &[Resource],
    path: &Path,
) -> Result<bool, Box<dyn Error>> {
    let path = path.canonicalize()?;
    let name = path.strip_prefix(root)?.to_str().ok_or("non-UTF8 path")?;
    if name.contains(".https.") {
        return Err("HTTPS tests require a secure WPT server".into());
    }
    let bytes = fs::read(static_file(root, &path)?)?;
    if name.ends_with(".html") || name.ends_with(".htm") {
        if name.ends_with("-manual.html") || name.ends_with("-manual.htm") {
            return Err("expected an automated HTTP window test".into());
        }
        let (source, encoding) = agent_browser_dom::decode_document(&bytes, None, true, None);
        let url = format!("http://web-platform.test/{name}");
        let (tree, script_ids) = parse_html_document_with_scripts(&source, &url, None)?;
        let mut variants = Vec::new();
        let mut timeout = Duration::from_secs(10);
        for id in DocumentQueries::get_elements_by_tag_name(&tree, tree.root(), "meta")? {
            let meta = tree.get(id)?;
            let content = meta.get_attribute("content").unwrap_or("");
            match meta.get_attribute("name") {
                Some("timeout") if content == "long" => timeout = Duration::from_secs(60),
                Some("variant") if content.is_empty() || content.starts_with(['?', '#']) => {
                    variants.push(content)
                }
                Some("variant") => return Err(format!("unsupported variant: {content}").into()),
                _ => {}
            }
        }
        let base = ada_url::Url::parse(tree.first_base_href().unwrap_or(&url), Some(&url))
            .map_err(|e| e.to_string())?;
        // Match the HTML crashtest type flag and directory rule in the WPT manifest.
        let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
        let crash = dir.split('/').any(|part| part == "crashtests")
            || file
                .rsplit_once('-')
                .is_some_and(|(_, flag)| flag.starts_with("crash."));
        let wait = if crash {
            check_paint_resources(&tree)?;
            let file = root.join("tools/wptrunner/wptrunner/executors/test-wait.js");
            let driver = fs::read_to_string(static_file(root, &file)?)?
                .replace("%(classname)s", "test-wait");
            Some(format!(
                "(function(){{{driver}\n}})(() => {{ globalThis.__wptCrashDone = true; }})"
            ))
        } else {
            None
        };
        let mut page_resources = Vec::new();
        for id in DocumentQueries::get_elements_by_tag_name(&tree, tree.root(), "link")? {
            let Some(href) = tree.get(id)?.stylesheet_href() else {
                continue;
            };
            let Ok(sheet) = ada_url::Url::parse(href, Some(base.href())) else {
                continue;
            };
            if sheet.origin().as_str() != "http://web-platform.test" {
                continue;
            }
            let address = sheet.href().split('#').next().unwrap();
            if resources.iter().chain(&page_resources).any(|r| {
                r.url == address
                    || address.strip_prefix("http://web-platform.test") == Some(r.url.as_str())
            }) {
                continue;
            }
            let (_, status) = static_request(address)?;
            let path = root.join(sheet.pathname().trim_start_matches('/'));
            if path.is_file() {
                page_resources.push(static_resource(root, &path, address, status)?);
            }
        }
        for id in script_ids {
            let Some(src) = tree.get(id)?.script_src() else {
                continue;
            };
            let script = ada_url::Url::parse(src, Some(base.href())).map_err(|e| e.to_string())?;
            if script.protocol() == "data:" {
                continue;
            }
            if script.origin().as_str() != "http://web-platform.test" {
                return Err(format!("script needs the WPT HTTP server: {src}").into());
            }
            let relative = script.pathname().trim_start_matches('/');
            if crash && relative == "resources/testdriver.js" {
                return Err("crashtest requires the WPT testdriver executor".into());
            }
            if !script.search().is_empty()
                || !matches!(
                    relative,
                    "resources/testharness.js" | "resources/testharnessreport.js"
                )
            {
                let address = script.href().split('#').next().unwrap();
                if !resources.iter().chain(&page_resources).any(|r| {
                    r.url == address
                        || address.strip_prefix("http://web-platform.test") == Some(r.url.as_str())
                }) {
                    let (_, status) = static_request(address)?;
                    page_resources.push(static_resource(
                        root,
                        &root.join(relative),
                        address,
                        status,
                    )?);
                }
            }
        }
        if variants.is_empty() {
            variants.push("");
        }
        let mut ok = true;
        for variant in variants {
            ok &= run_page(
                &format!("{name}{variant}"),
                &source,
                wait.as_deref(),
                encoding,
                harness,
                resources.iter().chain(&page_resources),
                &[],
                timeout,
            )?;
        }
        return Ok(ok);
    }
    let source = String::from_utf8(bytes)?;
    let window = name
        .strip_suffix(".js")
        .filter(|s| s.ends_with(".any") || s.ends_with(".window"))
        .map(|s| format!("{s}.html"))
        .ok_or("expected .any.js or .window.js")?;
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
            Some(("spec", _)) => {}
            Some(("title", text)) => title = Some(text),
            Some(("timeout", "long")) => timeout = Duration::from_secs(60),
            Some(("variant", v)) if v.is_empty() || v.starts_with(['?', '#']) => {
                variants.push(v.to_owned())
            }
            Some(("script", src))
                if !src.contains([':', '?', '#', '%', '\\']) && !src.starts_with("//") =>
            {
                let file = if let Some(abs) = src.strip_prefix('/') {
                    root.join(abs)
                } else {
                    path.parent().unwrap().join(src)
                };
                scripts.push((
                    src.to_owned(),
                    fs::read_to_string(static_file(root, &file)?)?,
                ));
            }
            _ => return Err(format!("unsupported window metadata: {meta}").into()),
        }
    }
    if variants.is_empty() {
        variants.push(String::new());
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
    scripts.push((format!("/{name}"), source));
    let mut ok = true;
    for variant in variants {
        ok &= run_page(
            &format!("{window}{variant}"),
            &html,
            None,
            "UTF-8",
            harness,
            resources.iter(),
            &scripts,
            timeout,
        )?;
    }
    Ok(ok)
}

fn run_page<'a>(
    url: &str,
    html: &str,
    crash_wait: Option<&str>,
    encoding: &'static str,
    harness: &str,
    resources: impl Iterator<Item = &'a Resource>,
    scripts: &[(String, String)],
    timeout: Duration,
) -> Result<bool, Box<dyn Error>> {
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 64 << 20,
            stack_bytes: 2 << 20,
            source_bytes: 4 << 20,
        },
        html,
        &format!("http://web-platform.test/{url}"),
        None,
        timeout,
        |page| {
            page.with_tree_mut(|tree| tree.encoding = encoding)?;
            if crash_wait.is_some() {
                page.evaluate(
                    "addEventListener('load', e => { if (e.isTrusted && (e.target === document || e.target === window)) globalThis.__wptCrashLoaded = true; })",
                    "crashtest-load.js",
                    timeout,
                )?;
            }
            page.register_module("/resources/testharness.js", harness)?;
            page.register_module("/resources/testharnessreport.js", REPORT)?;
            for (src, code) in scripts {
                page.register_module(src, code)?;
            }
            for Resource {
                url: src,
                status,
                content_type: mime,
                body,
            } in resources
            {
                if (200..300).contains(status)
                    && mime
                        .split(';')
                        .next()
                        .unwrap()
                        .trim()
                        .eq_ignore_ascii_case("text/javascript")
                    && let Ok(code) = std::str::from_utf8(body)
                {
                    page.register_module(src, code)?;
                }
                page.register_virtual_response_with_headers(
                    src,
                    *status,
                    vec![("Content-Type".into(), mime.clone())],
                    body,
                )?;
            }
            Ok(())
        },
    )?;
    let mut wait = crash_wait;
    let mut elapsed = Duration::ZERO;
    loop {
        if let Some(missing) = page.first_missing_offline_resource()? {
            eprintln!(
                "{url}: no offline response for {missing}; supply a static --resource or use the WPT HTTP server"
            );
            return Ok(false);
        }
        if crash_wait.is_some() {
            if let Some(driver) = wait
                && page.evaluate_to_string(
                    "globalThis.__wptCrashLoaded === true",
                    "report.js",
                    timeout,
                )? == "true"
            {
                page.evaluate(driver, "test-wait.js", timeout)?;
                wait = None;
            }
            if wait.is_none() {
                page.with_layout(
                    1280.0,
                    720.0,
                    |tree, layout| -> Result<(), Box<dyn Error>> {
                        check_paint_resources(tree)?;
                        for style in layout.styles.values() {
                            if let Some(image) = style
                                .properties
                                .get("background-image")
                                .and_then(|v| agent_browser_layout::parse_background_image_url(v))
                                && !image.starts_with("data:")
                            {
                                return Err(format!(
                                    "offline rasterizer cannot load background image: {image}"
                                )
                                .into());
                            }
                        }
                        std::hint::black_box(agent_browser_layout::render_page_to_framebuffer(
                            tree, layout,
                        ));
                        Ok(())
                    },
                )??;
                if page.evaluate_to_string(
                    "globalThis.__wptCrashDone === true",
                    "report.js",
                    timeout,
                )? == "true"
                {
                    drop(page);
                    println!("{url}: crashtest loaded and painted (native top-level framebuffer)");
                    return Ok(true);
                }
            }
        } else if page.evaluate_to_string("typeof __wptResults", "report.js", timeout)? == "string"
        {
            println!(
                "{url}: {}",
                page.evaluate_to_string("__wptResults", "report.js", timeout)?
            );
            return Ok(page.evaluate_to_string("String(__wptOK)", "report.js", timeout)? == "true");
        }
        if elapsed >= timeout {
            let kind = if crash_wait.is_some() {
                "crashtest"
            } else {
                "test harness"
            };
            eprintln!("{url}: {kind} did not complete");
            return Ok(false);
        }
        let step = Duration::from_millis(if crash_wait.is_some() { 16 } else { 100 });
        page.advance_timers(step, timeout)?;
        elapsed += step;
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let root = Path::new(
        &args
            .next()
            .ok_or("usage: wpt_window WPT_ROOT [--resource ROOT_RELATIVE_PATH] TEST...")?,
    )
    .canonicalize()?;
    // testharness and our local reporter are executor code installed in every page.
    let harness = fs::read_to_string(static_path(&root, &root.join("resources/testharness.js"))?)?;
    let mut resources = Vec::new();
    let mut paths = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--resource" {
            let name = args.next().ok_or("missing resource path")?;
            let (path, status) = static_request(&name)?;
            resources.push(static_resource(
                &root,
                &root.join(path),
                &format!("/{}", name.split('#').next().unwrap()),
                status,
            )?);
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

#[test]
fn a_missing_fixture_cannot_pass_as_an_empty_response() {
    let html = r#"<script>
        const xhr = new XMLHttpRequest();
        xhr.open("GET", "/empty.txt", false);
        xhr.send();
        globalThis.__wptOK = xhr.status === 200 && xhr.responseText === "";
        globalThis.__wptResults = String(__wptOK);
    </script>"#;
    let run = |resources: &[Resource]| {
        run_page(
            "fixture.html",
            html,
            None,
            "UTF-8",
            "",
            resources.iter(),
            &[],
            Duration::from_secs(2),
        )
        .unwrap()
    };
    assert!(!run(&[]));
    assert!(run(&[Resource {
        url: "/empty.txt".into(),
        status: 200,
        content_type: "text/plain".into(),
        body: Vec::new()
    }]));
}

#[test]
fn static_script_uses_the_adjacent_response_headers() -> Result<(), Box<dyn Error>> {
    let root = env::current_dir()?.join(format!("wpt-headers-{}", std::process::id()));
    fs::create_dir(&root)?;
    let check = || -> Result<(), Box<dyn Error>> {
        let dir = root.join("scripts");
        fs::create_dir(&dir)?;
        // An ancestor's headers do not apply to the script.
        fs::write(root.join("__dir__.headers"), "X-Ancestor: true")?;
        let script = dir.join("message.js");
        fs::write(&script, b"globalThis.message = '\x80'")?;
        let headers = dir.join("__dir__.headers");
        let mime = "text/javascript; charset=windows-1252";
        fs::write(&headers, format!("Content-Type: {mime}"))?;
        let resource = static_resource(&root, &script, "/scripts/message.js", 200)?;
        assert!(run_page(
            "fixture.html",
            r#"<meta charset=utf-8><script src="/scripts/message.js"></script><script>
                const xhr = new XMLHttpRequest();
                xhr.open("GET", "/scripts/message.js", false);
                xhr.send();
                globalThis.__wptOK = globalThis.message === "€" &&
                    xhr.getResponseHeader("Content-Type") === "text/javascript; charset=windows-1252";
                globalThis.__wptResults = String(__wptOK);
            </script>"#,
            None,
            "UTF-8",
            "",
            [&resource].into_iter(),
            &[],
            Duration::from_secs(2),
        )?);
        fs::write(
            sidecar(&script, ".headers"),
            "X-Content-Type-Options: nosniff",
        )?;
        assert!(static_resource(&root, &script, "/scripts/message.js", 200).is_err());
        Ok(())
    };
    let result = check();
    fs::remove_dir_all(root)?;
    result
}

#[test]
fn status_pipeline_preserves_the_resource_and_rejects_other_transformations() {
    assert_eq!(
        static_request("x.js?pipe=header(a,b)&%70ipe=status%28404%29#ignored").unwrap(),
        ("x.js", 404)
    );
    assert_eq!(static_request("x.js?tag=a&pipe=").unwrap(), ("x.js", 200));
    assert!(static_request("x.js?pipe=status(404)|header(X-Test,yes)").is_err());
    assert!(static_request("x.js?pipe=status(1000)").is_err());
}

#[test]
fn a_resource_inserted_at_the_last_crash_frame_cannot_be_skipped() {
    let run = |resources: &[Resource]| {
        run_page(
            "late-style-crash.html",
            "<!doctype html><body></body>",
            Some(
                r#"requestAnimationFrame(() => {
            const link = document.createElement('link');
            link.rel = 'stylesheet';
            link.href = '/late.css';
            document.head.append(link);
            globalThis.__wptCrashDone = true;
        })"#,
            ),
            "UTF-8",
            "",
            resources.iter(),
            &[],
            Duration::from_secs(1),
        )
    };
    assert!(!run(&[]).unwrap());
    let error = run(&[Resource {
        url: "/late.css".into(),
        status: 200,
        content_type: "text/css".into(),
        body: b"body{color:red}".to_vec(),
    }])
    .unwrap_err();
    assert!(error.to_string().contains("/late.css"));
}
