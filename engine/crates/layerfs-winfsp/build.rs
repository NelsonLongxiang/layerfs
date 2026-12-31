//! Only the opt-in x64 MSVC adapter links the official import library.
fn main() {
    if std::env::var_os("CARGO_FEATURE_WINFSP").is_none()
        || std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
    {
        return;
    }
    println!("cargo:rerun-if-env-changed=WINFSP_LIB");
    if let Some(dir) = std::env::var_os("WINFSP_LIB") {
        println!(
            "cargo:rustc-link-search=native={}",
            std::path::Path::new(&dir).display()
        );
    }
    println!("cargo:rustc-link-lib=dylib=winfsp-x64");
}
