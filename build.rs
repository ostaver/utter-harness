//! Embeds the app icon and version metadata into the Windows executable.

#[path = "build/providers.rs"]
mod providers;
#[path = "src/providers/schema.rs"]
mod schema;

fn main() {
    println!("cargo:rerun-if-changed=build/providers.rs");
    println!("cargo:rerun-if-changed=src/providers/schema.rs");
    providers::compile();
    // Re-run when the icon changes.
    println!("cargo:rerun-if-changed=assets/system/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // winresource copies the package version into FileVersion/ProductVersion.
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=UTTER_OFFICIAL_BUILD");
    if std::env::var("UTTER_OFFICIAL_BUILD").as_deref() == Ok("1")
        && std::env::var("PROFILE").as_deref() == Ok("release")
    {
        println!("cargo:rustc-env=UTTER_OFFICIAL_BUILD=1");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/system/icon.ico");
        res.set(
            "FileDescription",
            "Utter Harness — native AI chat & agent harness",
        );
        res.set("ProductName", "Utter Harness");
        res.set("LegalCopyright", "© OSTAVER");
        res.compile()
            .unwrap_or_else(|e| panic!("failed to embed Windows resources: {e}"));
    }
}
