fn main() {
    println!("cargo:rustc-check-cfg=cfg(rove_native_csharp)");
    println!("cargo:rerun-if-env-changed=ROVE_NATIVE_PROFILE_LIBS");
    if std::env::var_os("ROVE_NATIVE_PROFILE_LIBS").is_some()
        && std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc")
    {
        println!("cargo:rustc-cfg=rove_native_csharp");
    }

    let source = "../../grammars/tree-sitter-shaderlab/src";
    println!("cargo:rerun-if-changed={source}");
    cc::Build::new()
        .include(source)
        .file(format!("{source}/parser.c"))
        .file(format!("{source}/scanner.c"))
        .compile("tree_sitter_shaderlab");
}
