use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=native/capsule.c");
    println!("cargo:rerun-if-changed=native/article.c");
    let output = Command::new("pkg-config")
        .args([
            "--cflags",
            "--libs",
            "gtk4",
            "gtk4-layer-shell-0",
            "libxml-2.0",
        ])
        .output()
        .expect("pkg-config is required");
    assert!(
        output.status.success(),
        "install GTK4, gtk4-layer-shell and libxml2 development files"
    );
    let mut build = cc::Build::new();
    for flag in String::from_utf8(output.stdout).unwrap().split_whitespace() {
        if let Some(name) = flag.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={name}");
        } else if let Some(path) = flag.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={path}");
        } else {
            build.flag(flag);
        }
    }
    build
        .files(["native/capsule.c", "native/article.c"])
        .compile("jarvis_native");
}
