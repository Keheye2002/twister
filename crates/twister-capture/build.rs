fn main() {
    #[cfg(target_os = "macos")]
    {
        use std::env;
        use std::path::PathBuf;
        use std::process::Command;

        println!("cargo:rerun-if-changed=src/macos_sck.swift");

        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let helper_bin = out_dir.join("twister-sck-helper");

        let status = Command::new("swiftc")
            .args([
                "-swift-version",
                "5",
                "-O",
                "src/macos_sck.swift",
                "-framework",
                "ScreenCaptureKit",
                "-framework",
                "VideoToolbox",
                "-framework",
                "AudioToolbox",
                "-framework",
                "CoreGraphics",
                "-framework",
                "CoreMedia",
                "-framework",
                "CoreVideo",
                "-framework",
                "Foundation",
                "-o",
            ])
            .arg(&helper_bin)
            .status()
            .expect("failed to invoke swiftc for macOS native capture helper");

        assert!(
            status.success(),
            "swiftc failed compiling src/macos_sck.swift"
        );
    }
}
