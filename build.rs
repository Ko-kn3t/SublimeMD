fn main() {
    // The bindings name frameworks this app never calls. Don't load them at launch.
    println!("cargo:rustc-link-arg=-Wl,-dead_strip_dylibs");
    println!("cargo:rerun-if-changed=build.rs");
}
