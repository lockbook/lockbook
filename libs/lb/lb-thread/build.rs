fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo::rerun-if-changed=src/xpc/bridge.c");
        let mut build = cc::Build::new();
        println!("cargo::rerun-if-env-changed=LB_XPC_TEST");
        if std::env::var_os("LB_XPC_TEST").is_some() {
            build.define("LB_XPC_TEST", None);
        }
        if std::env::var_os("CARGO_FEATURE_SERVICE").is_some() {
            build.define("LB_SERVICE", None);
        }
        build
            .file("src/xpc/bridge.c")
            .flag("-fblocks")
            .compile("lb_xpc");
        println!("cargo::rustc-link-lib=framework=Security");
        println!("cargo::rustc-link-lib=framework=CoreFoundation");
    }
}
