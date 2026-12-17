//! Exercise the offline CLI without a daemon, display or USB device.
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
};
use vk_core::{
    FRAME_BYTES, RGBA_BYTES, Rotation,
    config::random_id,
    encode,
    preview::{test_chart, write_bmp},
};

fn render(root: &Path, preview: &str, frame: &str, angle: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vk-daemon"));
    command
        .current_dir(root)
        .args(["render", preview, frame, angle]);
    command
}

#[test]
fn render_preserves_existing_outputs_and_can_retry_after_conflict() {
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let run = |preview: &str, frame: &str| {
        render(&root, preview, frame, "90")
            .output()
            .unwrap()
            .status
            .success()
    };
    let bmp = root.join("new.bmp");
    let bin = root.join("old.bin");
    fs::write(&bin, b"original").unwrap();
    assert!(!run("new.bmp", "old.bin"));
    assert_eq!(fs::read(&bin).unwrap(), b"original");
    assert!(!bmp.try_exists().unwrap());
    fs::rename(&bin, root.join("backup.bin")).unwrap();

    assert!(!run("new.bmp", "new.bmp"));
    assert!(!run("new.bmp", "./new.bmp"));
    assert!(!run("new.bmp/.", "other.bin"));
    assert!(!run("new.bmp", "other.bin/."));
    assert!(!run("new.bmp", "missing/frame.bin"));
    fs::create_dir(root.join("subdir")).unwrap();
    assert!(!run("new.bmp", "subdir/../new.bmp"));
    assert!(!bmp.try_exists().unwrap());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::symlink;
        symlink("not-created.bin", root.join("link.bin")).unwrap();
        assert!(!run("new.bmp", "link.bin"));
        assert!(
            root.join("link.bin")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert!(!root.join("not-created.bin").try_exists().unwrap());
        symlink("subdir", root.join("linked-dir")).unwrap();
        assert!(!run("linked-dir/same.bmp", "subdir/same.bmp"));
        assert!(!root.join("subdir/same.bmp").try_exists().unwrap());
        assert!(!bmp.try_exists().unwrap());
    }

    // Distinct parent directories must each be staged on their own filesystem.
    assert!(run("new.bmp", "subdir/new.bin"));
    assert!(!run("new.bmp", "other.bin"));
    assert!(!root.join("other.bin").try_exists().unwrap());
    let mut chart = vec![0; RGBA_BYTES];
    test_chart(&mut chart).unwrap();
    let mut preview = Vec::new();
    write_bmp(&mut preview, &chart).unwrap();
    let mut frame = vec![0; FRAME_BYTES];
    encode(&chart, &mut frame, Rotation::Cw90).unwrap();
    assert_eq!(fs::read(&bmp).unwrap(), preview);
    assert_eq!(fs::read(root.join("subdir/new.bin")).unwrap(), frame);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn simultaneous_exports_to_the_same_names_have_one_winner() {
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let start = |angle| {
        render(&root, "preview.bmp", "frame.bin", angle)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut clockwise = start("90");
    let mut counterclockwise = start("270");
    let clockwise = clockwise.wait().unwrap().success();
    let counterclockwise = counterclockwise.wait().unwrap().success();
    assert_ne!(clockwise, counterclockwise);
    assert_eq!(root.read_dir().unwrap().count(), 2);

    let mut chart = vec![0; RGBA_BYTES];
    test_chart(&mut chart).unwrap();
    let mut preview = Vec::new();
    write_bmp(&mut preview, &chart).unwrap();
    let mut frame = vec![0; FRAME_BYTES];
    let angle = if clockwise {
        Rotation::Cw90
    } else {
        Rotation::Ccw90
    };
    encode(&chart, &mut frame, angle).unwrap();
    assert_eq!(fs::read(root.join("preview.bmp")).unwrap(), preview);
    assert_eq!(fs::read(root.join("frame.bin")).unwrap(), frame);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn render_obeys_restrictive_umask_without_requiring_a_new_directory() {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();

    for (mask, expected_mode) in [(0o177, 0o600), (0o277, 0o400), (0o777, 0)] {
        let mut command = render(&root, "preview.bmp", "frame.bin", "90");
        // SAFETY: the callback runs just before exec and only calls umask.
        // Changing it here affects the child only, not parallel Rust tests.
        unsafe {
            command.pre_exec(move || {
                libc::umask(mask);
                Ok(())
            });
        }
        let result = command.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        let mut outputs: Vec<_> = root
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        outputs.sort();
        assert_eq!(outputs, [root.join("frame.bin"), root.join("preview.bmp")]);
        for file in &outputs {
            let metadata = fs::metadata(file).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, expected_mode);
            assert!(metadata.len() >= FRAME_BYTES as u64);
            fs::remove_file(file).unwrap();
        }
    }
    fs::remove_dir(root).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn render_short_relative_outputs_from_a_long_working_directory() {
    use std::os::unix::ffi::OsStrExt;
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let mut deep = fs::canonicalize(&root).unwrap();
    while deep.as_os_str().as_bytes().len() < 4080 {
        let n = (4079 - deep.as_os_str().as_bytes().len()).min(180);
        if n == 0 {
            break;
        }
        deep.push("p".repeat(n));
        fs::create_dir(&deep).unwrap();
    }

    let result = render(&deep, "preview.bmp", "frame.bin", "270")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(deep.read_dir().unwrap().count(), 2);
    assert_eq!(
        fs::metadata(deep.join("frame.bin")).unwrap().len(),
        FRAME_BYTES as u64
    );
    assert!(
        fs::read(deep.join("preview.bmp"))
            .unwrap()
            .starts_with(b"BM")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(windows)]
fn case_variants_follow_the_destination_filesystem() {
    // Probe the ordinary directory semantics instead of assuming all Windows
    // directories are insensitive. This covers a non-ASCII pair on either.
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let (a_name, b_name) = ("Ä-render.bmp", "ä-render.bmp");
    let (a, b) = (root.join(a_name), root.join(b_name));
    fs::File::create_new(&a).unwrap();
    let distinct = match fs::File::create_new(&b) {
        Ok(file) => {
            drop(file);
            fs::remove_file(&b).unwrap();
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => panic!("could not determine directory name behavior: {error}"),
    };
    fs::remove_file(&a).unwrap();

    let result = render(&root, a_name, b_name, "90").output().unwrap();
    if distinct {
        assert!(result.status.success(), "{result:?}");
        assert!(fs::read(&a).unwrap().starts_with(b"BM"));
        assert_eq!(fs::metadata(&b).unwrap().len(), FRAME_BYTES as u64);
        assert_eq!(root.read_dir().unwrap().count(), 2);
    } else {
        assert!(!result.status.success());
        if a.try_exists().unwrap() {
            // For an unsupported directory query the filesystem can detect
            // the alias only on the second publication. The first stays whole.
            assert!(fs::read(&a).unwrap().starts_with(b"BM"));
            assert!(String::from_utf8_lossy(&result.stderr).contains("complete preview left at"));
            assert_eq!(root.read_dir().unwrap().count(), 1);
        } else {
            assert_eq!(root.read_dir().unwrap().count(), 0);
        }
    }
    fs::remove_dir_all(root).unwrap();
}
