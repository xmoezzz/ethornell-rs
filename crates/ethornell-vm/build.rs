// Platform cfg aliases for file access.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_MOBILE").is_some() {
        mobile_build();
    }
    println!("cargo::rustc-check-cfg=cfg(fd_policy)");
    println!("cargo::rustc-check-cfg=cfg(hosted_files)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let unix = std::env::var_os("CARGO_CFG_UNIX").is_some();
    // Cargo unifies features across consumers. A desktop build still needs
    // the window renderer when another dependency enables console support.
    println!("cargo::rustc-check-cfg=cfg(console_backend)");
    let native_console = os == "vita" || os == "horizon";
    let console_host = std::env::var_os("CARGO_FEATURE_CONSOLE").is_some()
        && std::env::var_os("CARGO_FEATURE_DESKTOP").is_none()
        && !matches!(os.as_str(), "android" | "ios")
        && arch != "wasm32";
    if native_console || console_host {
        println!("cargo::rustc-cfg=console_backend");
    }

    // The consoles are `unix` to Rust but have no directory descriptors;
    // like the web, they hand the engine their file roots instead.
    let hosted = arch == "wasm32" || native_console;
    if hosted {
        println!("cargo::rustc-cfg=hosted_files");
    } else if unix {
        println!("cargo::rustc-cfg=fd_policy");
    }
}

fn mobile_build() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // oboe-sys uses libc++_static; its ABI support must be linked too.
        println!("cargo:rustc-link-arg=-lc++abi");
    }
    let rev = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=ETHORNELL_SOURCE_REV={rev}");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    if let Ok(reference) = std::fs::read_to_string("../../.git/HEAD")
        && let Some(reference) = reference.trim().strip_prefix("ref: ")
    {
        println!("cargo:rerun-if-changed=../../.git/{reference}");
    }
}
