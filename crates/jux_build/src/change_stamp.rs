use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChangeStamp {
    identity: [u8; 24],
    change_seconds: i64,
    change_nanos: u32,
}

#[cfg(unix)]
pub(crate) fn capture(_path: &Path, metadata: &fs::Metadata) -> Option<ChangeStamp> {
    use std::os::unix::fs::MetadataExt;
    let nanos = u32::try_from(metadata.ctime_nsec()).ok()?;
    if nanos == 0 || nanos >= 1_000_000_000 {
        return None;
    }
    let mut identity = [0; 24];
    identity[..8].copy_from_slice(&metadata.dev().to_le_bytes());
    identity[8..16].copy_from_slice(&metadata.ino().to_le_bytes());
    Some(ChangeStamp {
        identity,
        change_seconds: metadata.ctime(),
        change_nanos: nanos,
    })
}

#[cfg(windows)]
pub(crate) fn capture(path: &Path, _metadata: &fs::Metadata) -> Option<ChangeStamp> {
    use std::{mem::size_of, os::windows::io::AsRawHandle};
    #[repr(C)]
    #[derive(Default)]
    struct BasicInfo {
        creation: i64,
        access: i64,
        write: i64,
        change: i64,
        attributes: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct IdInfo {
        volume: u64,
        id: [u8; 16],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            buffer: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    let file = fs::File::open(path).ok()?;
    let mut basic = BasicInfo::default();
    let mut id = IdInfo::default();
    // SAFETY: the handle is live and both output buffers match their Windows information classes.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            0,
            (&raw mut basic).cast(),
            u32::try_from(size_of::<BasicInfo>()).ok()?,
        ) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                18,
                (&raw mut id).cast(),
                u32::try_from(size_of::<IdInfo>()).ok()?,
            ) != 0
    };
    if !ok || basic.change <= 0 || basic.change % 10_000_000 == 0 {
        return None;
    }
    let mut identity = [0; 24];
    identity[..8].copy_from_slice(&id.volume.to_le_bytes());
    identity[8..].copy_from_slice(&id.id);
    Some(ChangeStamp {
        identity,
        change_seconds: basic.change / 10_000_000,
        change_nanos: u32::try_from(basic.change % 10_000_000).ok()? * 100,
    })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn capture(_path: &Path, _metadata: &fs::Metadata) -> Option<ChangeStamp> {
    None
}
