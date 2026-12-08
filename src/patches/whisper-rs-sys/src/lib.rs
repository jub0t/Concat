#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

// Concat: the CPU questions whisper-rs asks, answered in the shared build.
//
// With GGML_BACKEND_DL the CPU backend is a module ggml loads at run time,
// one per x86_64 generation, and none of them is linked: so nothing linked
// defines ggml_cpu_has_*. whisper-rs's `SystemInfo::default` calls four of
// them, and a build without LTO - the quick test profile - keeps that
// function and fails to link (LNK2019); the shipping profile's LTO drops it
// first. Defined here, from the CPU's own feature bits, which is what the
// loaded module answers too. The static build links ggml-cpu, which defines
// them, so these are the shared build's alone.
#[cfg(all(ggml_backend_dl, any(target_arch = "x86", target_arch = "x86_64")))]
mod cpu_has {
    use std::os::raw::c_int;

    #[unsafe(no_mangle)]
    pub extern "C" fn ggml_cpu_has_avx() -> c_int {
        c_int::from(std::is_x86_feature_detected!("avx"))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn ggml_cpu_has_avx2() -> c_int {
        c_int::from(std::is_x86_feature_detected!("avx2"))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn ggml_cpu_has_fma() -> c_int {
        c_int::from(std::is_x86_feature_detected!("fma"))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn ggml_cpu_has_f16c() -> c_int {
        c_int::from(std::is_x86_feature_detected!("f16c"))
    }
}
