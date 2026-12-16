use rquickjs::{Context, Module, Runtime};
use std::{env, fs, path::PathBuf};

#[path = "src/web_apis.rs"]
mod web_apis;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_bootstrap)");
    println!("cargo:rerun-if-changed=src/dom.js");
    println!("cargo:rerun-if-changed=src/event_interfaces.js");
    println!("cargo:rerun-if-changed=src/event_target.js");
    println!("cargo:rerun-if-changed=src/canvas_path.js");
    println!("cargo:rerun-if-changed=src/style_interfaces.js");
    println!("cargo:rerun-if-changed=src/file_list.js");
    println!("cargo:rerun-if-changed=src/host_events.js");
    println!("cargo:rerun-if-changed=../../vendor/web-streams-polyfill/polyfill.js");
    for path in [
        "web_apis.rs",
        "stylesheets.js",
        "message_ports.js",
        "abort_interfaces.js",
        "video_frame.js",
        "resize_interfaces.js",
        "geometry_interfaces.js",
        "structured_clone.js",
    ] {
        println!("cargo:rerun-if-changed=src/{path}");
    }
    if env::var_os("HOST") != env::var_os("TARGET") {
        return;
    }
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (name, source) in [
        (
            "page-init",
            concat!(
                include_str!("src/dom.js"),
                "(",
                include_str!("src/event_interfaces.js"),
                ",",
                include_str!("src/event_target.js"),
                ",",
                include_str!("src/canvas_path.js"),
                ",",
                include_str!("src/style_interfaces.js"),
                ");\n",
                include_str!("src/file_list.js"),
                "\n;",
                include_str!("../../vendor/web-streams-polyfill/polyfill.js"),
                "\n;",
                include_str!("src/host_events.js")
            ),
        ),
        ("web-apis", web_apis::WEB_APIS_BOOTSTRAP_SCRIPT),
        (
            "style-interfaces",
            concat!(
                "export default ",
                include_str!("src/style_interfaces.js"),
                ";"
            ),
        ),
    ] {
        let bytes = context.with(|ctx| {
            Module::declare(ctx, format!("agent-browser:{name}"), source)
                .unwrap()
                .write(Default::default())
                .unwrap()
        });
        fs::write(out.join(format!("{name}.qjs")), bytes).unwrap();
    }
    println!("cargo:rustc-cfg=native_bootstrap");
}
