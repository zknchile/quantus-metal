fn main() {
    println!("cargo:rerun-if-env-changed=RANDOMX_LIB_DIR");
    if std::env::var_os("CARGO_FEATURE_RX0").is_some() {
        let dir = std::env::var("RANDOMX_LIB_DIR")
            .expect("Set RANDOMX_LIB_DIR to the directory containing RandomX v1.2.3 librandomx.a");
        println!("cargo:rerun-if-changed={dir}/librandomx.a");
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=static=randomx");
        println!("cargo:rustc-link-lib=dylib=c++");
    }
}
