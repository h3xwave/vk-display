//! Offline export. Each destination must be new; a failed pair is rolled back.
use std::{
    error::Error,
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    path::Path,
};
use vk_core::{
    FRAME_BYTES, RGBA_BYTES, Rotation, encode,
    preview::{test_chart, write_bmp},
};

pub(super) fn export(bmp: &Path, binary: &Path, rotation: Rotation) -> Result<(), Box<dyn Error>> {
    let mut src = vec![0; RGBA_BYTES];
    test_chart(&mut src)?;
    let mut out = vec![0; FRAME_BYTES];
    encode(&src, &mut out, rotation)?;
    write_pair(bmp, binary, |preview, frame| {
        let mut writer = BufWriter::new(preview);
        write_bmp(&mut writer, &src)?;
        writer.flush()?;
        frame.write_all(&out)
    })?;
    Ok(())
}

fn write_pair(
    bmp: &Path,
    binary: &Path,
    write: impl FnOnce(&mut File, &mut File) -> io::Result<()>,
) -> io::Result<()> {
    // Reserve both names before writing, including when they alias. Neither
    // file is kept until both writes and both syncs have succeeded.
    with_new_file(bmp, |preview| {
        with_new_file(binary, |frame| {
            write(preview, frame)?;
            preview.sync_all()?;
            frame.sync_all()
        })
    })
}

fn with_new_file(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_WRITE};
        options
            .access_mode(FILE_GENERIC_WRITE | DELETE)
            .share_mode(0);
    }
    let mut file = options.open(path)?;
    write(&mut file).map_err(|error| match discard(path, &file) {
        Ok(()) => error,
        Err(cleanup) => io::Error::new(
            error.kind(),
            format!("{error}; could not roll back {}: {cleanup}", path.display()),
        ),
    })
}

#[cfg(windows)]
fn discard(_path: &Path, file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: this live, exclusive handle was created with DELETE access.
    // The OS receives a valid FILE_DISPOSITION_INFO for the duration of the call.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn discard(path: &Path, file: &File) -> io::Result<()> {
    use std::{fs, os::unix::fs::MetadataExt};
    // Linux unlinks by name. Recheck against the still-open file and never
    // follow a replacement symlink during rollback.
    let ours = file.metadata()?;
    let current = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if (ours.dev(), ours.ino()) != (current.dev(), current.ino()) {
        return Err(io::Error::other("output was replaced; left untouched"));
    }
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    #[test]
    fn render_rolls_back_both_outputs_after_partial_writes() {
        let root = env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let bmp = root.join("preview.bmp");
        let bin = root.join("frame.bin");
        for fail_in_frame in [false, true] {
            let error = write_pair(&bmp, &bin, |preview, frame| {
                preview.write_all(b"BM")?;
                if fail_in_frame {
                    frame.write_all(&[0xff])?;
                }
                Err(io::ErrorKind::WriteZero.into())
            })
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WriteZero);
            assert!(!bmp.try_exists().unwrap());
            assert!(!bin.try_exists().unwrap());
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn rollback_leaves_a_replacement_untouched() {
        let root = env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let bmp = root.join("preview.bmp");
        let bin = root.join("frame.bin");
        let existing = root.join("existing.bmp");
        fs::write(&existing, b"original").unwrap();
        let error = write_pair(&bmp, &bin, |_, _| {
            fs::rename(&existing, &bmp)?;
            Err(io::ErrorKind::WriteZero.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(fs::read(&bmp).unwrap(), b"original");
        assert!(!bin.try_exists().unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
