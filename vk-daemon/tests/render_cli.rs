//! Exercise the offline CLI without a daemon, display or USB device.
use std::{env, fs, process::Command};
use vk_core::{
    FRAME_BYTES, RGBA_BYTES, Rotation,
    config::random_id,
    encode,
    preview::{test_chart, write_bmp},
};

#[test]
fn render_preserves_existing_outputs_and_can_retry_after_conflict() {
    let root = env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let render = |preview: &str, frame: &str| {
        Command::new(env!("CARGO_BIN_EXE_vk-daemon"))
            .current_dir(&root)
            .args(["render", preview, frame, "90"])
            .output()
            .unwrap()
            .status
            .success()
    };
    let bmp = root.join("new.bmp");
    let bin = root.join("old.bin");
    fs::write(&bin, b"original").unwrap();
    assert!(!render("new.bmp", "old.bin"));
    assert_eq!(fs::read(&bin).unwrap(), b"original");
    assert!(!bmp.try_exists().unwrap());
    fs::rename(&bin, root.join("backup.bin")).unwrap();

    assert!(!render("new.bmp", "new.bmp"));
    assert!(!render("new.bmp", "./new.bmp"));
    assert!(!render("new.bmp", "missing/frame.bin"));
    assert!(!bmp.try_exists().unwrap());

    assert!(render("new.bmp", "old.bin"));
    assert!(!render("new.bmp", "other.bin"));
    assert!(!root.join("other.bin").try_exists().unwrap());
    let mut chart = vec![0; RGBA_BYTES];
    test_chart(&mut chart).unwrap();
    let mut preview = Vec::new();
    write_bmp(&mut preview, &chart).unwrap();
    let mut frame = vec![0; FRAME_BYTES];
    encode(&chart, &mut frame, Rotation::Cw90).unwrap();
    assert_eq!(fs::read(&bmp).unwrap(), preview);
    assert_eq!(fs::read(&bin).unwrap(), frame);
    fs::remove_dir_all(root).unwrap();
}
