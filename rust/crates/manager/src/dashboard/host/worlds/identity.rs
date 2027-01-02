use super::*;

#[cfg(windows)]
pub(in crate::dashboard::host) type Id = (u64, u64);
#[cfg(unix)]
pub(in crate::dashboard::host) type Id = (u64, u64, Option<std::time::SystemTime>);

#[cfg(unix)]
pub(in crate::dashboard::host) fn identity(path: &Path) -> Option<Id> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(path).ok()?;
    // Include birth time where available to distinguish recycled inodes.
    Some((m.dev(), m.ino(), m.created().ok()))
}

#[cfg(windows)]
pub(in crate::dashboard::host) fn identity(path: &Path) -> Option<Id> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file stays open and info is writable for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    (index != 0).then_some((info.dwVolumeSerialNumber.into(), index))
}
