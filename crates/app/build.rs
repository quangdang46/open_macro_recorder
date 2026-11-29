fn main() {
    // PlaybackForm strip (W2-M1): the SAME component crates/ui compiles —
    // crates/app cannot depend on crates/ui, so the .slint is compiled
    // here too (image assets resolve relative to the .slint file, which
    // lives under crates/ui/ui and points at the shared assets/ tree).
    println!("cargo:rerun-if-changed=../ui/ui/playback_strip.slint");
    slint_build::compile("../ui/ui/playback_strip.slint").unwrap();

    // Windows icon for compiled macro exes: `openrecorder-run` IS
    // the extp.etl template (compile embeds its bytes into outputs),
    // and the original embeds `app.ico` as its
    // ApplicationIcon (extp.csproj). Scoped to `openrecorder-run` only;
    // `openrecorder-compile` is a build tool, not the shipped runner.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../assets/recorder/app.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/recorder/app.ico"
        ));
        // VS_VERSIONINFO mirroring extp.etl's AssemblyInfo.cs:
        // FileVersion/AssemblyVersion 0.1.0.0, Company "OpenMacroRecorder Macro
        // Recorder", Product/Title "MacroRecorder", Copyright
        // "Copyright © OpenMacroRecorder 2010-2021".
        let version_5_9_0_0: u64 = (5u64 << 48) | (9u64 << 32) | (0u64 << 16) | 0u64;
        res.set("CompanyName", "OpenMacroRecorder")
            .set("FileDescription", "MacroRecorder")
            // extp_etl compiles as assembly "ExeTemplate" — Cecil's
            // asm.Write preserves that identity in the template's
            // version resource, so compiled exes carry it too.
            .set("InternalName", "ExeTemplate")
            .set("LegalCopyright", "Copyright © OpenMacroRecorder 2010-2021")
            .set("OriginalFilename", "ExeTemplate.exe")
            .set("ProductName", "MacroRecorder")
            .set_version_info(winresource::VersionInfo::FILEVERSION, version_5_9_0_0)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, version_5_9_0_0)
            .set_version_info(winresource::VersionInfo::FILEFLAGSMASK, 0x3F)
            .set_version_info(winresource::VersionInfo::FILEOS, 0x00040004)
            .set_version_info(winresource::VersionInfo::FILETYPE, 1)
            .set_version_info(winresource::VersionInfo::FILESUBTYPE, 0)
            // .NET emits both the fixed-fileinfo fields AND the
            // StringFileInfo "FileVersion"/"ProductVersion" strings.
            .set("FileVersion", "0.1.0.0")
            .set("ProductVersion", "0.1.0.0");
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
