use rquickjs::{Context, Module, Runtime};
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_bootstrap)");
    println!("cargo:rerun-if-changed=src/dom.js");
    println!("cargo:rerun-if-changed=src/event_interfaces.js");
    println!("cargo:rerun-if-changed=src/event_target.js");
    println!("cargo:rerun-if-changed=src/file_list.js");
    println!("cargo:rerun-if-changed=src/host_events.js");
    println!("cargo:rerun-if-changed=../../vendor/web-streams-polyfill/polyfill.js");
    if env::var_os("HOST") != env::var_os("TARGET") {
        return;
    }
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();
    let code = context.with(|ctx| {
        Module::declare(
            ctx,
            "agent-browser:page-init",
            concat!(
                include_str!("src/dom.js"),
                "(",
                include_str!("src/event_interfaces.js"),
                ",",
                include_str!("src/event_target.js"),
                ");\n",
                include_str!("src/file_list.js"),
                "\n;",
                include_str!("../../vendor/web-streams-polyfill/polyfill.js"),
                "\n;",
                include_str!("src/host_events.js")
            ),
        )
        .unwrap()
        .write(Default::default())
        .unwrap()
    });
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("page-init.qjs"),
        code,
    )
    .unwrap();
    println!("cargo:rustc-cfg=native_bootstrap");
}
