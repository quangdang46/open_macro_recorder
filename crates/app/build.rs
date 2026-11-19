fn main() {
    // Windows icon for compiled macro exes: `openrecorder-compile`
    // copies `openrecorder-run` next to the output, so this binary IS
    // the extp.etl template — the original embeds `app.ico` as its
    // ApplicationIcon (extp.csproj). Scoped to `openrecorder-run` only;
    // `openrecorder-compile` is a build tool, not the shipped runner.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../assets/recorder/app.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/recorder/app.ico"
        ));
        // Same cross-compile caveat as crates/ui/build.rs — warn, don't
        // fail, when no rc toolchain is available off-Windows.
        let result = res.compile_for("openrecorder-run");
        if let Err(e) = result {
            if cfg!(windows) {
                panic!("winresource failed to embed the runner icon: {e}");
            }
            println!(
                "cargo:warning=winresource could not embed the runner icon \
                 (need llvm-rc or RC_PATH): {e}"
            );
        }
    }
}
