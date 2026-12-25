fn main() {
    // libcef.so fica ao lado do binário.
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    println!("cargo::rerun-if-changed=build.rs");
}
