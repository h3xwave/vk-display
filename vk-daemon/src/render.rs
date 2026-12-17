//! Offline export: publish only complete files and never replace a name.
use std::{
    error::Error,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};
use vk_core::{
    FRAME_BYTES, RGBA_BYTES, Rotation, encode,
    preview::{test_chart, write_bmp},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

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
    let (bmp, binary) = (output_path(bmp)?, output_path(binary)?);
    if same_output(&bmp, &binary) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "output files must be distinct",
        ));
    }
    // Avoid publishing anything for an ordinary conflict. The actual
    // publication still uses no-replace operations: these checks can go stale.
    require_absent(&bmp)?;
    require_absent(&binary)?;

    with_stage(&bmp, |preview, bmp_file| {
        with_stage(&binary, |frame, bin_file| {
            write(bmp_file, bin_file)?;
            bmp_file.sync_all()?;
            bin_file.sync_all()?;

            preview.publish(&bmp, bmp_file)?;
            frame.publish(&binary, bin_file).map_err(|error| {
                // Render relative names as given. Get an absolute path only
                // for the diagnostic, never for a filesystem operation.
                let complete_preview = std::path::absolute(&bmp).unwrap_or_else(|_| bmp.clone());
                with_context(
                    error,
                    format_args!(
                        "complete preview left at {}; retry with different output names",
                        complete_preview.display()
                    ),
                )
            })
        })
    })
}

fn output_path(path: &Path) -> io::Result<PathBuf> {
    let leaf = path.file_name().filter(|_| {
        let terminal = path
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(|&byte| byte == b'/' || (cfg!(windows) && byte == b'\\'))
            .next()
            .unwrap_or_default();
        !terminal.is_empty() && terminal != b"." && terminal != b".."
    });
    let Some(leaf) = leaf else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an output file name",
        ));
    };
    // A POSIX filename can legitimately contain these characters. On
    // Windows reject streams and names subject to Win32 suffix trimming.
    let bytes = leaf.as_encoded_bytes();
    if cfg!(windows) && (bytes.contains(&b':') || bytes.ends_with(b".") || bytes.ends_with(b" ")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an ordinary output file name",
        ));
    }
    #[cfg(windows)]
    return std::path::absolute(path);
    #[cfg(target_os = "linux")]
    Ok(path.to_owned())
}

fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn same_output(a: &Path, b: &Path) -> bool {
    let (Some(leaf_a), Some(leaf_b)) = (a.file_name(), b.file_name()) else {
        return false;
    };
    let (parent_a, parent_b) = (output_parent(a), output_parent(b));
    // Resolve aliases through .., symlinks or junctions when possible.
    // Lack of read access does not waive the final no-replace check.
    let same_parent = parent_a == parent_b
        || matches!(
            (fs::canonicalize(parent_a), fs::canonicalize(parent_b)),
            (Ok(a), Ok(b)) if a == b
        );
    if !same_parent {
        return false;
    }
    if leaf_a == leaf_b {
        return true;
    }
    #[cfg(windows)]
    {
        windows::case_alias(parent_a, leaf_a, leaf_b)
    }
    #[cfg(target_os = "linux")]
    false
}

fn require_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        // Let publication decide on write-only directories.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
    .map_err(|e| with_context(e, path.display()))
}

fn with_context(error: io::Error, context: impl std::fmt::Display) -> io::Error {
    io::Error::new(error.kind(), format!("{error}: {context}"))
}

struct Stage {
    path: PathBuf,
    created: bool,
    #[cfg(target_os = "linux")]
    directory: linux::Directory,
}

impl Stage {
    fn publish(&mut self, destination: &Path, file: &File) -> io::Result<()> {
        #[cfg(windows)]
        let published = windows::publish_new(destination, file);
        #[cfg(target_os = "linux")]
        let published = self.directory.publish(&self.path, destination);
        #[cfg(target_os = "linux")]
        let _ = file;
        let moved = published.map_err(|error| {
            with_context(error, format_args!("publishing {}", destination.display()))
        })?;
        // A rename consumes the staging name, whereas a hard link does not.
        self.created = !moved;
        Ok(())
    }

    fn finish(
        &self,
        destination: &Path,
        file: Option<&File>,
        mut result: io::Result<()>,
    ) -> io::Result<()> {
        let append_cleanup = |result: io::Result<()>, path: &Path, cleanup: io::Error| {
            let context = format!(
                "could not clean up staging path {}: {cleanup}",
                path.display()
            );
            match result {
                Ok(()) => Err(io::Error::new(
                    cleanup.kind(),
                    format!(
                        "complete output left at {}: {context}",
                        destination.display()
                    ),
                )),
                Err(error) => Err(with_context(error, context)),
            }
        };
        if self.created
            && let Some(file) = file
            && let Err(error) = self.discard(file)
            && error.kind() != io::ErrorKind::NotFound
        {
            result = append_cleanup(result, &self.path, error);
        }
        result
    }

    fn discard(&self, file: &File) -> io::Result<()> {
        #[cfg(windows)]
        return windows::discard_stage(file);
        #[cfg(target_os = "linux")]
        self.directory.discard(&self.path, file)
    }

    fn create(&self) -> io::Result<File> {
        #[cfg(windows)]
        return windows::open_stage(&self.path);
        #[cfg(target_os = "linux")]
        self.directory.create(&self.path)
    }
}

fn with_stage(
    destination: &Path,
    f: impl FnOnce(&mut Stage, &mut File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = output_parent(destination);
    let temporary = parent.join(format!(".vk-render-{}.tmp", vk_core::config::random_id()?));

    let mut stage = Stage {
        path: temporary,
        created: false,
        #[cfg(target_os = "linux")]
        directory: linux::Directory::open(parent).map_err(|error| {
            with_context(
                error,
                format_args!("opening output directory {}", parent.display()),
            )
        })?,
    };

    match stage.create() {
        Ok(mut file) => {
            stage.created = true;
            let result = f(&mut stage, &mut file);
            stage.finish(destination, Some(&file), result)
        }
        Err(error) => stage.finish(
            destination,
            None,
            Err(with_context(
                error,
                format_args!(
                    "staging {}; choose a directory allowing temporary file creation and removal",
                    destination.display()
                ),
            )),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn test_directory() -> PathBuf {
        let root = env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn writes_and_syncs_both_before_either_final_name_is_created() {
        let root = test_directory();
        let bmp = root.join("preview.bmp");
        let bin = root.join("frame.bin");
        for fail_in_frame in [false, true] {
            let error = write_pair(&bmp, &bin, |preview, frame| {
                preview.write_all(b"BM")?;
                if fail_in_frame {
                    frame.write_all(&[0xff])?;
                }
                assert!(!bmp.try_exists().unwrap());
                assert!(!bin.try_exists().unwrap());
                Err(io::ErrorKind::WriteZero.into())
            })
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WriteZero);
            assert_eq!(root.read_dir().unwrap().count(), 0);
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn late_second_conflict_keeps_the_complete_preview_and_the_existing_bin() {
        let root = test_directory();
        let bmp = root.join("preview.bmp");
        let bin = root.join("frame.bin");
        // Another ordinary writer completes its output while this pair is
        // still being staged. Never delete the completed preview to undo it.
        let error = write_pair(&bmp, &bin, |preview, frame| {
            preview.write_all(b"complete preview")?;
            frame.write_all(b"complete frame")?;
            fs::write(&bin, b"existing other frame")
        })
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("complete preview left at"));
        assert!(message.contains(&bmp.display().to_string()));
        assert!(message.contains("retry with different output names"));
        assert_eq!(fs::read(&bmp).unwrap(), b"complete preview");
        assert_eq!(fs::read(&bin).unwrap(), b"existing other frame");
        assert_eq!(root.read_dir().unwrap().count(), 2);
        fs::remove_file(&bmp).unwrap();
        fs::remove_file(&bin).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn late_first_conflict_never_keeps_the_second_output() {
        let root = test_directory();
        let bmp = root.join("preview.bmp");
        let bin = root.join("frame.bin");
        write_pair(&bmp, &bin, |preview, frame| {
            preview.write_all(b"complete preview")?;
            frame.write_all(b"complete frame")?;
            fs::write(&bmp, b"existing other preview")
        })
        .unwrap_err();
        assert_eq!(fs::read(&bmp).unwrap(), b"existing other preview");
        assert_eq!(root.read_dir().unwrap().count(), 1);
        fs::remove_file(&bmp).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
