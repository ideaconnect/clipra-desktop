//! Generates the FFmpeg bindings. FFmpeg is found with pkg-config (Linux), or in `FFMPEG_DIR`
//! (with `include/` and `lib/`, as in the Windows "lgpl-shared" builds). The Vulkan headers come
//! from the system, or from `VULKAN_SDK` / `VULKAN_HEADERS_DIR` (with `include/`).

use std::env;
use std::path::PathBuf;

const LIBS: [&str; 5] = ["avformat", "avcodec", "avutil", "swresample", "swscale"];

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    println!("cargo:rerun-if-env-changed=VULKAN_HEADERS_DIR");

    let mut include_paths: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = env::var("FFMPEG_DIR") {
        let dir = PathBuf::from(dir);
        include_paths.push(dir.join("include"));
        println!(
            "cargo:rustc-link-search=native={}",
            dir.join("lib").display()
        );
        for lib in LIBS {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    } else {
        for lib in LIBS {
            let found = pkg_config::Config::new()
                .atleast_version(match lib {
                    "avformat" => "62",
                    "avcodec" => "62",
                    "avutil" => "60",
                    _ => "0",
                })
                .probe(&format!("lib{lib}"))
                .unwrap_or_else(|e| panic!("FFmpeg 9 development files (lib{lib}) not found: {e}"));
            include_paths.extend(found.include_paths);
        }
    }
    for var in ["VULKAN_HEADERS_DIR", "VULKAN_SDK"] {
        if let Ok(dir) = env::var(var) {
            include_paths.push(PathBuf::from(dir).join("include"));
        }
    }

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .allowlist_function("(av|avformat|avcodec|avio|swr|sws)_.*")
        .allowlist_type("(AV|Swr|Sws|Vk|PFN_vk).*")
        .allowlist_var("(AV|AVIO|FF|LIBAV|SWS|SWR|VK)_.*")
        // Newtypes, never Rust enums: FFmpeg and Vulkan hand out values (flag combinations,
        // values from newer versions) that a Rust enum could not hold without undefined behaviour.
        .default_enum_style(bindgen::EnumVariation::NewType {
            is_bitfield: false,
            is_global: false,
        })
        .bitfield_enum("AVVkFrameFlags")
        .bitfield_enum("Vk.*FlagBits.*")
        .prepend_enum_name(false)
        .derive_default(true)
        .layout_tests(false)
        .generate_comments(false);
    for path in &include_paths {
        builder = builder.clang_arg(format!("-I{}", path.display()));
    }
    let bindings = builder.generate().expect("generate the FFmpeg bindings");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs");
    bindings
        .write_to_file(out)
        .expect("write the FFmpeg bindings");
}
