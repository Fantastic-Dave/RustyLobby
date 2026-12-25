fn main() {
    let c = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", c).expect("the interface compiles");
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
