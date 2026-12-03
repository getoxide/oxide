fn main() {
    println!("cargo:rerun-if-changed=windows/oxide.rc");
    println!("cargo:rerun-if-changed=windows/oxide.manifest");
    println!("cargo:rerun-if-changed=icons/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // `gpui-pre-windows` passes `/MANIFESTDEPENDENCY:...`, which causes `link.exe`
    // to emit a generated `1 24` manifest that collides (CVT1100) with
    // `oxide.rc`'s `1 24 "oxide.manifest"` unless `/MANIFEST:NO` is set.
    println!("cargo:rustc-link-arg=/MANIFEST:NO");

    let major = std::env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_string());
    let minor = std::env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "0".to_string());
    let patch = std::env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_string());
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());

    let macros = [
        format!("OXIDE_VER_MAJOR={major}"),
        format!("OXIDE_VER_MINOR={minor}"),
        format!("OXIDE_VER_PATCH={patch}"),
        format!("OXIDE_VER_STR=\"{version}\""),
    ];
    let macro_refs: Vec<&str> = macros.iter().map(String::as_str).collect();
    if let Err(err) = embed_resource::compile("windows/oxide.rc", &macro_refs).manifest_optional() {
        if cfg!(windows) {
            eprintln!("failed to compile Windows resources: {err}");
            std::process::exit(1);
        }
        println!("cargo:warning=skipping Windows resource compilation on non-Windows host: {err}");
    }
}
