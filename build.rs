fn main() {
    // libcef.so e as bibliotecas dela ficam ao lado do binário. DT_RPATH (e não
    // DT_RUNPATH) para valer também para as dependências do próprio libcef.
    println!("cargo::rustc-link-arg-bins=-Wl,--disable-new-dtags,-rpath,$ORIGIN");
    println!("cargo::rerun-if-changed=build.rs");
}
