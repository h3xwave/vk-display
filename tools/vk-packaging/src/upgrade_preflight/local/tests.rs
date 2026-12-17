use super::{fixture::Fixture, *};
use Kind::{Device, Directory, File, Indirect};
use Mode::{Installed, Portable};

const TARGET: &str = r"C:\Users\Maya\Local\VK Display";
const ROAMING: &str = r"C:\Users\Maya\Roaming";
const PROFILE: &str = r"C:\Users\Maya\Roaming\vk-display";

fn fixture() -> Fixture {
    let mut fs = Fixture::local();
    fs.add(PROFILE, Directory);
    fs
}
fn scan(fs: &Fixture, mode: Mode) -> Report {
    inspect(mode, TARGET, Some(ROAMING), fs)
}
fn binaries(fs: &mut Fixture) {
    for name in EXES {
        fs.add(&join(TARGET, name), File);
    }
}

#[test]
fn missing_target_does_not_create_anything() {
    let fs = fixture();
    let snapshot = fs.paths.clone();
    for (mode, base) in [(Portable, TARGET), (Installed, PROFILE)] {
        let report = scan(&fs, mode);
        assert_eq!(report.status, "CLEAR");
        assert_eq!(report.config.unwrap(), join(base, CONFIG));
        assert_eq!(fs.paths, snapshot);
    }
}
#[test]
fn empty_target_is_clear_in_both_modes() {
    let mut fs = fixture();
    fs.add(TARGET, Directory);
    assert_eq!(scan(&fs, Portable).status, "CLEAR");
    assert_eq!(scan(&fs, Installed).status, "CLEAR");
}
#[test]
fn missing_profile_is_not_created() {
    let fs = Fixture::local();
    assert_eq!(scan(&fs, Installed).status, "CLEAR");
    assert_eq!(fs.paths.len(), 1);
}
#[test]
fn complete_portable_copy_needs_review() {
    let mut fs = fixture();
    binaries(&mut fs);
    fs.add(&join(TARGET, MARKER), File);
    for dir in [TARGET, PROFILE] {
        fs.add(&join(dir, CONFIG), File);
    }
    let r = scan(&fs, Portable);
    assert_eq!(r.status, "REVIEW");
    assert!(r.detail.contains("locks are unverified"));
    assert_eq!(r.config.unwrap(), join(TARGET, CONFIG));
}
#[test]
fn installed_uses_roaming_config() {
    let mut fs = fixture();
    binaries(&mut fs);
    fs.add(&join(PROFILE, CONFIG), File);
    let r = scan(&fs, Installed);
    assert_eq!(r.status, "REVIEW");
    assert_eq!(r.config.unwrap(), join(PROFILE, CONFIG));
}
#[test]
fn portable_directory_cannot_be_used_for_installed_mode() {
    let mut fs = fixture();
    binaries(&mut fs);
    for name in [MARKER, CONFIG] {
        fs.add(&join(TARGET, name), File);
        assert_eq!(scan(&fs, Installed).status, "BLOCKED");
        fs.remove(&join(TARGET, name));
    }
}
#[test]
fn unmarked_binaries_not_portable() {
    let mut fs = fixture();
    binaries(&mut fs);
    assert_eq!(scan(&fs, Portable).status, "BLOCKED");
}
#[test]
fn partial_or_unrecognized_copy_is_blocked() {
    for name in [EXES[0], EXES[1], MARKER, CONFIG, "other.txt"] {
        let mut fs = fixture();
        fs.add(&join(TARGET, name), File);
        assert_eq!(scan(&fs, Portable).status, "BLOCKED");
    }
}
#[test]
fn all_markers_binaries_and_effective_configs_must_be_regular() {
    let mut fs = fixture();
    binaries(&mut fs);
    fs.add(&join(TARGET, MARKER), File);
    for name in [EXES[0], EXES[1], MARKER, CONFIG] {
        for kind in [Directory, Indirect, Device] {
            fs.add(&join(TARGET, name), kind);
            assert_eq!(scan(&fs, Portable).status, "BLOCKED");
        }
        fs.add(&join(TARGET, name), File);
    }
    fs.remove(&join(TARGET, MARKER));
    fs.remove(&join(TARGET, CONFIG));
    fs.add(&join(PROFILE, CONFIG), Indirect);
    let r = scan(&fs, Installed);
    assert_eq!(r.status, "BLOCKED");
    assert!(r.detail.contains(&join(PROFILE, CONFIG)));
}
#[test]
fn profile_overlap_is_case_insensitive() {
    for target in [PROFILE.to_owned(), ROAMING.to_owned(), join(PROFILE, "App")] {
        assert!(
            inspect(Portable, &target.to_uppercase(), Some(ROAMING), &fixture())
                .detail
                .contains("overlap")
        );
    }
}
#[test]
fn similarly_named_profile_sibling_is_allowed() {
    assert_eq!(
        inspect(
            Portable,
            &format!("{PROFILE}-copy"),
            Some(ROAMING),
            &fixture()
        )
        .status,
        "CLEAR"
    );
}
#[test]
fn aliases_are_expanded_for_a_missing_child() {
    let mut fs = fixture();
    let alias = r"C:\Users\Maya\ROAMIN~1";
    fs.add(alias, Directory);
    fs.aliases.insert(folded(alias), ROAMING.into());
    let child = join(alias, r"vk-display\child");
    assert!(
        inspect(Portable, &child, Some(ROAMING), &fs)
            .detail
            .contains("overlap")
    );
}
#[test]
fn multiple_letters_on_one_disk_cannot_mask_overlap() {
    let mut fs = fixture();
    fs.volumes.insert("d:".into(), "disk0".into());
    let target = r"D:\Users\Maya\Roaming\vk-display\child";
    fs.add(target, Directory);
    assert!(
        inspect(Portable, target, Some(ROAMING), &fs)
            .detail
            .contains("overlap")
    );
}
#[test]
fn stop_before_traversing_an_indirect_parent() {
    let mut fs = fixture();
    fs.add(parent(TARGET), Indirect);
    assert_eq!(scan(&fs, Portable).status, "BLOCKED");
    assert!(
        !fs.calls
            .borrow()
            .iter()
            .any(|(op, p)| p == TARGET || (*op == "long_path" && p == parent(TARGET)))
    );
}
#[test]
fn ambiguous_paths_get_no_filesystem_access() {
    let fs = fixture();
    for name in [
        r"\\server\share\folder",
        r"\\?\C:\folder",
        r"\\.\C:\folder",
        "C:drive-relative",
        "relative",
        "C:/",
        "C:/one/../two",
        "C:/folder./child",
        "C:/folder /child",
        "C:/CON.txt",
        "C:/COM¹.log",
        "C:/file:stream",
        "C:/invalid*",
        &format!("C:/{}", "长".repeat(256)),
        &format!("C:/{}", "🌂".repeat(128)),
    ] {
        assert_eq!(
            inspect(Portable, name, Some(ROAMING), &fs).status,
            "BLOCKED",
            "{name}"
        );
        assert!(fs.calls.borrow().is_empty());
    }
}
#[test]
fn mapped_target_or_profile_is_refused_before_metadata() {
    let fs = fixture();
    for (target, profile) in [("Z:/target", ROAMING), (TARGET, "Z:/appdata")] {
        assert_eq!(
            inspect(Installed, target, Some(profile), &fs).status,
            "BLOCKED"
        );
    }
    assert!(fs.calls.borrow().iter().all(|(op, _)| *op == "volume"));
}
#[test]
fn missing_appdata_never_passes() {
    let fs = fixture();
    assert_eq!(inspect(Installed, TARGET, None, &fs).status, "BLOCKED");
    assert!(fs.calls.borrow().is_empty());
}
#[test]
fn inaccessible_is_not_missing() {
    let mut fs = fixture();
    fs.add(TARGET, Directory);
    for op in ["kind", "is_empty", "long_path"] {
        fs.deny = Some(op);
        assert_eq!(scan(&fs, Portable).status, "BLOCKED");
    }
}
#[test]
fn classify_native_attributes_without_following_payload() {
    for (attrs, want) in [
        (0x10, Directory),
        (0x80, File),
        (1, File),
        (0x40, Device),
        (0x410, Indirect),
        (0x1000, Indirect),
        (0x40000, Indirect),
        (0x400000, Indirect),
    ] {
        assert_eq!(classify(attrs, || panic!()).unwrap(), Some(want));
    }
}
#[test]
fn only_not_found_is_missing() {
    for code in [2, 3, 5, 32] {
        let r = classify(u32::MAX, || std::io::Error::from_raw_os_error(code));
        if code == 2 || code == 3 {
            assert_eq!(r.unwrap(), None);
        } else {
            assert!(r.is_err());
        }
    }
}
#[test]
fn only_direct_disk_mappings_are_accepted() {
    assert_eq!(
        direct_volume(r"\Device\HarddiskVolume12").unwrap(),
        r"\device\harddiskvolume12"
    );
    for s in [
        r"\Device\Mup\server\share",
        r"\??\C:\Substitute",
        r"\Device\HarddiskVolume",
    ] {
        assert!(direct_volume(s).is_err());
    }
}
