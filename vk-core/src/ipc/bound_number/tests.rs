use super::*;
use crate::{
    config::{Config, random_id},
    ipc::key_path,
};
use std::{fs, io::Write, path::PathBuf};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("vk-single-bind-{}", random_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let mut open = fs::OpenOptions::new();
        open.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        open.open(key_path(&root.join("same.toml")))
            .unwrap()
            .write_all(random_id().unwrap().as_bytes())
            .unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn single_number_pin_matches_the_exact_saved_slot_and_freezes_existing_metadata() {
    let fixture = Fixture::new();
    let selected = fixture.0.join("same.toml");
    let other = fixture.0.join("same.backup");
    assert_eq!(key_path(&selected), key_path(&other));
    let endpoint = Endpoint::client(&selected).unwrap();
    let run = random_id().unwrap();
    let other_run = random_id().unwrap();
    let consent = NumberInputStatus {
        enabled: true,
        generation: 12,
    };
    assert!(
        endpoint.pin_single_number(&run, 8, consent).is_none(),
        "unsaved config"
    );

    let sample = Config::default().to_toml().unwrap();
    fs::write(&selected, &sample).unwrap();
    fs::write(&other, sample).unwrap();
    assert!(
        endpoint
            .pin_single_number(&run, 8, NumberInputStatus::default())
            .is_none()
    );

    let target = endpoint.pin_single_number(&run, 8, consent).unwrap();
    let proof = endpoint.config_identity(&run);
    assert!(target.matches_current(proof, &run, 8));
    let other_endpoint = Endpoint::client(&other).unwrap();
    assert!(!target.matches_current(other_endpoint.config_identity(&run), &run, 8));
    assert!(!target.matches_current(proof, &other_run, 8));
    assert!(!target.matches_current(proof, &run, 9));
    assert!(!target.matches_current(None, &run, 8));

    let zero = Value::try_from(0.).unwrap();
    let wire = serde_json::to_value(target.request(zero)).unwrap();
    assert_eq!(wire["op"], "push_bound_number");
    assert_eq!(wire["target"]["generation"], 12);
    assert_eq!(wire["target"]["instance"], run);
    assert!(!wire.to_string().contains("same.toml"));
    assert!(!format!("{target:?}").contains(&run));
    let Request::PushBoundNumber {
        target: received,
        value,
    } = serde_json::from_value(wire.clone()).unwrap()
    else {
        panic!("expected the bound single-value operation");
    };
    assert!(received.matches_current(proof, &run, 8));
    assert_eq!(value, zero);

    let mut invalid = wire;
    invalid["target"]["metric"] = serde_json::json!("cli.a");
    assert!(serde_json::from_value::<Request>(invalid).is_err());

    let old = Request::PushNumber {
        instance: run.clone(),
        base: 8,
        generation: 12,
        value: zero,
    };
    let legacy = serde_json::to_value(old).unwrap();
    assert_eq!(legacy["op"], "push_number");
    assert_eq!(legacy["instance"], run);
    assert_eq!(legacy["base"], 8);
    assert_eq!(legacy["generation"], 12);
    assert!(legacy.get("target").is_none());
}
