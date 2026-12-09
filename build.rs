fn main() {
    println!("cargo:rerun-if-changed=native/bridge.c");
    println!("cargo:rerun-if-changed=native/openvr_capi.h");
    cc::Build::new()
        .flag_if_supported("-Wno-unused-variable")
        .file("native/bridge.c")
        .compile("framevr_bridge");
    println!("cargo:rustc-link-lib=dl");
}
