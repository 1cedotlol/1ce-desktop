fn main() {
    // A window needs the newer common controls. The app has them in its manifest, a test has not.
    if std::env::var_os("CARGO_FEATURE_LIVE_TESTS").is_some() && cfg!(windows) {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    // The tests that build an app without a window only need that it opens without them.
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "debug") && cfg!(windows) {
        println!("cargo:rustc-link-arg=/DELAYLOAD:comctl32.dll");
        println!("cargo:rustc-link-arg=delayimp.lib");
    }
    tauri_build::build()
}
