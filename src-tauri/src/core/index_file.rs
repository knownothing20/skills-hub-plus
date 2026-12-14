//! Optional, disposable hints. A missing, damaged or incompatible file is a cache miss.
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

const LIMIT: u64 = 6 * 1024 * 1024;
pub(crate) fn load<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() < 32 || bytes.len() > LIMIT as usize {
        return None;
    }
    let (checksum, body) = bytes.split_at(32);
    if checksum != &Sha256::digest(body)[..] {
        return None;
    }
    serde_json::from_slice(body).ok()
}

pub(crate) fn save(path: &Path, data: &impl Serialize) {
    let write = || -> anyhow::Result<()> {
        let body = serde_json::to_vec(data)?;
        anyhow::ensure!(body.len() + 32 <= LIMIT as usize, "index too large");
        let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&tmp)?;
        let commit = || -> std::io::Result<()> {
            file.write_all(&Sha256::digest(&body))?;
            file.write_all(&body)?;
            drop(file);
            fs::rename(&tmp, path)
        };
        let result = commit();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        Ok(())
    };
    if let Err(err) = write() {
        log::warn!("[index] not saved: {err}");
    }
}

// Last-write dates alone can be restored by an offline copy. Ask for the
// filesystem change time without reading the contents; fail closed if absent.
#[cfg(windows)]
pub(crate) fn changed(path: &Path, _: &fs::Metadata) -> Option<i64> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_READ_ATTRIBUTES,
    };
    let file = fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(path)
        .ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: file owns the handle for the call; the writable output and
    // supplied size exactly match the requested FileBasicInfo class.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    (ok != 0 && info.ChangeTime > 0).then_some(info.ChangeTime)
}
#[cfg(unix)]
pub(crate) fn changed(_: &Path, meta: &fs::Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    meta.ctime()
        .checked_mul(1_000_000_000)?
        .checked_add(meta.ctime_nsec())
}
#[cfg(not(any(unix, windows)))]
pub(crate) fn changed(_: &Path, _: &fs::Metadata) -> Option<i64> {
    None
}
