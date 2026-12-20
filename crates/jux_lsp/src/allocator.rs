//! Allocator settings apply only to the long-running language server.
pub(crate) fn tune() {
    #[cfg(all(unix, not(target_os = "macos")))]
    for name in [c"arenas.dirty_decay_ms", c"arenas.muzzy_decay_ms"] {
        // SAFETY: both named jemalloc controls accept an ssize_t in milliseconds.
        let _ = unsafe { tikv_jemalloc_ctl::raw::write(name.to_bytes_with_nul(), 1000_isize) };
    }
}

pub(crate) fn release() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: usize) -> usize;
        }
        // SAFETY: NULL selects all registered zones and a zero goal requests best effort.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}
