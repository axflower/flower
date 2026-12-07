fn main() {
    println!("cargo:rerun-if-changed=linux");

    #[cfg(all(target_os = "linux", feature = "linux-ibus"))]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
            return;
        }
        const LIBRARY: &str = "ibus-1.0";
        let spec = pkg_config::Config::new()
            .atleast_version("1.5.26")
            .cargo_metadata(false)
            .probe(LIBRARY)
            .expect("install the IBus development package (libibus-1.0-dev on Debian/Ubuntu)");
        cc::Build::new()
            .file("linux/ibus.c")
            .includes(spec.include_paths)
            .compile("flower_ibus_native");
        // Emit the native library flags after the archive that references them.
        let spec = pkg_config::Config::new()
            .atleast_version("1.5.26")
            .cargo_metadata(false)
            .probe(LIBRARY)
            .expect("IBus development package was just located");
        for path in spec.link_paths {
            println!("cargo:rustc-link-search=native={}", path.display());
        }
        for lib in spec.libs {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
