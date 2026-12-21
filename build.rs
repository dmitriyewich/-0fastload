fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo::rustc-cdylib-link-arg=/DEBUG:NONE");
    }
    // Only the ASI bypasses CRT startup. The unit test executable uses std.
    for arg in [
        "/ENTRY:DllMain@12",
        "/NODEFAULTLIB",
        "/MANIFEST:NO",
        "/OPT:REF,ICF",
    ] {
        println!("cargo::rustc-cdylib-link-arg={arg}");
    }
}
