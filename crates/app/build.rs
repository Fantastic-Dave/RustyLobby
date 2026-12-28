use std::{env, path::PathBuf, process::Command};

const PLUGINS: [&str; 5] = ["fluxer", "stoat", "irc", "mumble", "logger"];

fn main() {
    let c = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", c).expect("the interface compiles");
    plugins();
    // `RL_CHECK_ONLY` lets `cargo check` run without the Android NDK.
    // Keeps WebRTC's Java entry points in the Android library; the linker would drop them as unused.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") && std::env::var_os("RL_CHECK_ONLY").is_none() {
        webrtc_sys_build::configure_jni_symbols().expect("WebRTC's Java symbols");
    }
    #[cfg(windows)]
    {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("../../assets/icon.ico");
        let _ = r.compile();
    }
}

/// Builds the plugins that come with the app, from the source next to it, into files it carries along.
fn plugins() {
    let src = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../plugins");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    for d in ["api/src", "kit/src", "fluxer", "stoat", "irc", "mumble", "logger", "Cargo.toml", "Cargo.lock"] { println!("cargo:rerun-if-changed={}", src.join(d).display()) }
    // Already built elsewhere, for a toolchain without the wasm target.
    println!("cargo:rerun-if-env-changed=RL_PLUGINS");
    if let Some(d) = env::var_os("RL_PLUGINS").map(PathBuf::from) {
        for p in PLUGINS { let p = format!("{p}.wasm"); std::fs::copy(d.join(&p), out.join(&p)).expect("RL_PLUGINS holds the plugins"); }
        return;
    }
    let mut c = Command::new(env::var("CARGO").unwrap());
    c.current_dir(&src).args(["build", "--release", "--locked", "--target", "wasm32-unknown-unknown"]).args(PLUGINS.iter().flat_map(|p| ["-p", p])).arg("--target-dir").arg(out.join("plugins"));
    // What this build was told about its own target means nothing to theirs.
    for (k, _) in env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if k.contains("RUSTFLAGS") || k.starts_with("CARGO_CFG_") || k.starts_with("CARGO_FEATURE_") || k.starts_with("CARGO_ENCODED") || k.starts_with("CARGO_TARGET_") || k.starts_with("CARGO_PROFILE_") || k == "CARGO_BUILD_TARGET" || k == "RUSTC_WORKSPACE_WRAPPER" || k == "TARGET" { c.env_remove(k); }
    }
    let ok = c.status().is_ok_and(|s| s.success());
    assert!(ok, "The included plugins didn't build. They need: rustup target add wasm32-unknown-unknown");
    for p in PLUGINS {
        std::fs::copy(out.join(format!("plugins/wasm32-unknown-unknown/release/{p}.wasm")), out.join(format!("{p}.wasm"))).expect("the plugin was built");
    }
}
