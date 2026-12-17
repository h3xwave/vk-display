//! Opaque profile selection binding for the dedicated diagnostic operation.
use super::{Endpoint, valid_id};
use serde::{Deserialize, Serialize};
use siphasher::sip128::{Hasher128, SipHasher24};
use std::{fmt, fs, hash::Hasher, io, path::Path};

/// An authenticated local endpoint is not always unique to one config file:
/// paths with different extensions may address the same existing IPC key.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DiagnosticProfile([u8; 16]);

impl fmt::Debug for DiagnosticProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DiagnosticProfile(..)")
    }
}

impl Endpoint {
    /// Match the exact selected profile slot without putting paths on the wire.
    /// This is a binding within existing IPC auth, not a second auth mechanism.
    /// Normal requests never resolve the profile and never carry this marker.
    pub fn diagnostic_profile(&self, instance: &str) -> Option<DiagnosticProfile> {
        if !valid_id(instance) {
            return None;
        }
        let key = u128::from_str_radix(&self.key, 16).ok()?.to_be_bytes();
        let name = self.profile_name.as_deref()?;
        let parent = self.root.canonicalize().ok()?;
        if !parent.is_dir() || !plain_profile_slot(&parent.join(name)) {
            return None;
        }
        let mut hash = SipHasher24::new_with_key(&key);
        hash.write(b"vk-display:diagnostic-profile:v1");
        for value in [
            instance.as_bytes(),
            parent.as_os_str().as_encoded_bytes(),
            name.as_encoded_bytes(),
        ] {
            hash.write(&(value.len() as u64).to_le_bytes());
            hash.write(value);
        }
        Some(DiagnosticProfile(hash.finish128().as_bytes()))
    }
}

fn plain_profile_slot(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return false;
                }
            }
            metadata.is_file()
        }
        // A not-yet-saved default config is still a distinct profile slot.
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Config, random_id},
        ipc::key_path,
    };
    use std::io::Write;

    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("vk-profile-{}", random_id().unwrap()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write_key(path: &Path) {
            let mut opts = fs::OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(key_path(path)).unwrap();
            file.write_all(random_id().unwrap().as_bytes()).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn legal_same_stem_configs_share_ipc_but_only_the_selected_profile_binds() {
        let fixture = Fixture::new();
        let selected = fixture.0.join("display.toml");
        let other = fixture.0.join("display.backup");
        let sample = Config::default().to_toml().unwrap();
        fs::write(&selected, &sample).unwrap();
        fs::write(&other, sample).unwrap();
        Fixture::write_key(&selected);

        let daemon_endpoint = Endpoint::client(&selected).unwrap();
        let studio_endpoint = Endpoint::client(&fixture.0.join(".").join("display.toml")).unwrap();
        let studio_other_endpoint = Endpoint::client(&other).unwrap();
        assert_eq!(key_path(&selected), key_path(&other));
        assert_eq!(daemon_endpoint.name(), studio_other_endpoint.name());

        let same_run = random_id().unwrap();
        let daemon_binding = daemon_endpoint.diagnostic_profile(&same_run).unwrap();
        let same_config = studio_endpoint.diagnostic_profile(&same_run).unwrap();
        let other_config = studio_other_endpoint.diagnostic_profile(&same_run).unwrap();
        assert_eq!(same_config, daemon_binding);
        assert_ne!(other_config, daemon_binding);
        assert_ne!(
            studio_endpoint.diagnostic_profile(&random_id().unwrap()),
            Some(daemon_binding)
        );

        let json = serde_json::to_string(&same_config).unwrap();
        assert!(!json.contains("display"));
        assert_eq!(
            serde_json::from_str::<DiagnosticProfile>(&json).unwrap(),
            daemon_binding
        );
        assert_eq!(format!("{same_config:?}"), "DiagnosticProfile(..)");
        assert!(
            studio_endpoint
                .diagnostic_context(same_run, false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn default_unsaved_profile_binds_but_directory_and_unresolved_inputs_do_not() {
        let fixture = Fixture::new();
        let path = fixture.0.join("unsaved.toml");
        Fixture::write_key(&path);
        let endpoint = Endpoint::client(&path).unwrap();
        let instance = random_id().unwrap();
        assert!(endpoint.diagnostic_profile(&instance).is_some());
        fs::create_dir(&path).unwrap();
        assert_eq!(endpoint.diagnostic_profile(&instance), None);
        assert_eq!(endpoint.diagnostic_context(instance, true).unwrap(), None);
        assert_eq!(endpoint.diagnostic_profile("unknown run"), None);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_directory_aliases_match_but_linked_profile_files_fall_back() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let resolved = fixture.0.join("profile-dir");
        fs::create_dir(&resolved).unwrap();
        let selected = resolved.join("display.toml");
        fs::write(&selected, Config::default().to_toml().unwrap()).unwrap();
        Fixture::write_key(&selected);
        let alternate_dir = fixture.0.join("profile-dir-shortcut");
        symlink(&resolved, &alternate_dir).unwrap();
        let linked_file = resolved.join("display.link");
        symlink(&selected, &linked_file).unwrap();

        let instance = random_id().unwrap();
        let target = Endpoint::client(&selected)
            .unwrap()
            .diagnostic_profile(&instance)
            .unwrap();
        assert_eq!(
            Endpoint::client(&alternate_dir.join("display.toml"))
                .unwrap()
                .diagnostic_profile(&instance),
            Some(target)
        );
        assert_eq!(
            Endpoint::client(&linked_file)
                .unwrap()
                .diagnostic_profile(&instance),
            None
        );
    }
}
