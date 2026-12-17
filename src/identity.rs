//! Persistent cache keys combine filesystem identity with metadata change time.
//! A missing or inconsistent value means the contents must be read again.
use std::fs::{File, Metadata};

#[cfg(unix)]
pub(crate) fn opened(file: &File, meta: &Metadata) -> Option<String> {
    unix_key(&file.metadata().ok()?, meta)
}

#[cfg(unix)]
fn unix_key(current: &Metadata, meta: &Metadata) -> Option<String> {
    use std::os::unix::fs::MetadataExt;

    if !current.is_file()
        || !meta.is_file()
        || current.ino() == 0
        || current.nlink() == 0
        || (current.ctime() == 0 && current.ctime_nsec() == 0)
        || current.dev() != meta.dev()
        || current.ino() != meta.ino()
        || current.ctime() != meta.ctime()
        || current.ctime_nsec() != meta.ctime_nsec()
        || current.len() != meta.len()
        || current.modified().ok()? != meta.modified().ok()?
    {
        return None;
    }
    Some(format!(
        "unix:{}:{}:{}:{:09}",
        current.dev(),
        current.ino(),
        current.ctime(),
        current.ctime_nsec()
    ))
}

#[cfg(windows)]
pub(crate) fn opened(file: &File, meta: &Metadata) -> Option<String> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_BASIC_INFO, FILE_ID_INFO,
    };

    const SKIP: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY;
    if !meta.is_file() || meta.file_attributes() & SKIP != 0 {
        return None;
    }
    let handle = file.as_raw_handle();
    let mut stat = BY_HANDLE_FILE_INFORMATION::default();
    let mut id = FILE_ID_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: the borrowed File keeps the handle open. Each output buffer is
    // the exact struct and byte length required by its information class.
    let ok = unsafe {
        GetFileInformationByHandle(handle, &mut stat) != 0
            && GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                std::ptr::from_mut(&mut id).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            ) != 0
            && GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                std::ptr::from_mut(&mut basic).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
    };
    let size = (u64::from(stat.nFileSizeHigh) << 32) | u64::from(stat.nFileSizeLow);
    if !ok
        || (stat.dwFileAttributes | basic.FileAttributes) & SKIP != 0
        || stat.nNumberOfLinks == 0
        || id.VolumeSerialNumber == 0
        || id.FileId.Identifier == [0; 16]
        || basic.ChangeTime <= 0
        || size != meta.len()
        || basic.LastWriteTime as u64 != meta.last_write_time()
        || basic.CreationTime as u64 != meta.creation_time()
    {
        return None;
    }
    Some(format!(
        "win:{}:{}:{}",
        id.VolumeSerialNumber,
        hex::encode(id.FileId.Identifier),
        basic.ChangeTime
    ))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn opened(_: &File, _: &Metadata) -> Option<String> {
    None
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn two_handles_agree_and_stale_metadata_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, b"one").unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        let file = File::open(&path).unwrap();
        let key = opened(&File::open(&path).unwrap(), &meta);
        assert_eq!(key, opened(&file, &meta));
        assert!(
            key.is_some(),
            "test volume needs stable file IDs and change times"
        );
        fs::write(&path, b"longer").unwrap();
        assert!(opened(&file, &meta).is_none());
    }

    #[test]
    fn replacement_with_the_same_size_and_mtime_has_a_new_key() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, b"one").unwrap();
        let meta = fs::metadata(&path).unwrap();
        let old = opened(&File::open(&path).unwrap(), &meta).unwrap();
        fs::rename(&path, temp.path().join("previous")).unwrap();
        fs::write(&path, b"two").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        assert_ne!(
            opened(&File::open(&path).unwrap(), &fs::metadata(&path).unwrap()).unwrap(),
            old
        );
    }
}
