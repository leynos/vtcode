//! Process-wide selection shared by the binary and throughput control.
//! Build features select an allocator. Reclamation still needs measurement.

/// Report the selected allocator without inferring effective purge settings.
pub(crate) const fn allocator_name() -> &'static str {
    if cfg!(feature = "profiling") {
        "profiling"
    } else if cfg!(all(feature = "allocator-jemalloc", unix)) {
        "jemalloc"
    } else if cfg!(feature = "allocator-jemalloc") {
        "system"
    } else {
        "mimalloc"
    }
}

// `hotpath::main` installs its own allocator when profiling is enabled. Keep
// this module's allocator definitions mutually exclusive with that feature so
// `--all-features` remains a valid build configuration; profiling takes
// precedence over the selectable production allocators.
#[cfg(all(feature = "allocator-jemalloc", not(feature = "profiling"), unix))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(feature = "allocator-jemalloc", not(feature = "profiling"), unix))]
#[allow(
    unsafe_code,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
mod jemalloc_malloc_conf {
    /// jemalloc looks up `extern const char *malloc_conf` — a thin pointer,
    /// not a Rust `&[u8]` fat pointer.
    #[repr(transparent)]
    struct MallocConfPtr(*const u8);
    // SAFETY: `MallocConfPtr` is `#[repr(transparent)]` over a `*const u8` that
    // points exclusively at `static CONF: [u8; 63]` — statically-backed, immutable
    // data with no interior mutability. Sharing `&MallocConfPtr` across threads
    // only copies the pointer value itself (a `Copy` type) and, when dereferenced,
    // reads read-only bytes. There is no mutable aliasing of the pointed-to data
    // and the static lives for the entire program duration, so `Sync` is sound.
    unsafe impl Sync for MallocConfPtr {}
    static CONF: [u8; 63] = *b"prof:true,prof_active:false,lg_prof_sample:19,prof_final:false\0";
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    #[used]
    #[allow(
        unsafe_code,
        reason = "Intentional compatibility, platform, or test-only suppression."
    )]
    #[unsafe(export_name = "malloc_conf")]
    static MALLOC_CONF: MallocConfPtr = MallocConfPtr(CONF.as_ptr());
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[used]
    #[allow(
        unsafe_code,
        reason = "Intentional compatibility, platform, or test-only suppression."
    )]
    #[unsafe(export_name = "_rjem_malloc_conf")]
    static MALLOC_CONF: MallocConfPtr = MallocConfPtr(CONF.as_ptr());
}

#[cfg(all(not(feature = "allocator-jemalloc"), not(feature = "profiling")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
