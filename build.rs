fn main() {
    println!("cargo:rerun-if-changed=src/native_rdp.c");
    println!("cargo:rerun-if-changed=src/rdp_input.h");
    println!("cargo:rerun-if-changed=src/rdp_wire.h");
    let mut build=cc::Build::new();
    build.file("src/native_rdp.c").std("gnu11").flag_if_supported("-Werror=incompatible-pointer-types");
    for lib in ["freerdp-client3","freerdp3","winpr3"] {
        let info=pkg_config::Config::new().atleast_version("3.15").cargo_metadata(false)
            .probe(lib).unwrap_or_else(|e|panic!("Install FreeRDP 3 development packages ({lib}): {e}"));
        // System headers: hide deprecation notices inside FreeRDP itself.
        for dir in info.include_paths {build.flag("-isystem").flag(dir);}
    }
    build.compile("termforge_rdp");
    for lib in ["freerdp-client3","freerdp3","winpr3"] {
        pkg_config::probe_library(lib).unwrap();
    }
}
