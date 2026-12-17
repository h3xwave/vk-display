//! Windows PnP evidence only. Never expose raw Windows IDs on the wire.
//! This is a snapshot, not a device claim or authorization to start USB.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};
use vk_core::{
    ipc::DeviceCensus,
    usb_onboarding::{Blocker, Check, Target},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Parent,
    Hid,
    Bulk,
}

pub(crate) struct Node {
    pub id: u32,
    pub parent: Option<u32>,
    pub service: Option<String>,
    pub started: bool,
    pub arrival: Option<u64>,
}

pub(crate) struct Inventory {
    pub census: DeviceCensus,
    // Fixed role order makes a different SetupAPI enumeration order harmless.
    entries: [Option<(String, Node)>; 3],
}

impl Inventory {
    pub fn empty() -> Self {
        Self {
            census: DeviceCensus {
                parents: 0,
                hid: 0,
                bulk: 0,
                libusb0: 0,
                generic: 0,
            },
            entries: [None, None, None],
        }
    }

    pub fn observe(&mut self, full_id: String, read: impl FnOnce(Part) -> Node) {
        let mut fields = full_id.split('\\');
        if fields.next() != Some("USB") {
            return;
        }
        let part = match fields.next() {
            Some("VID_345F&PID_9132") => Part::Parent,
            Some("VID_345F&PID_9132&MI_00") => Part::Hid,
            Some("VID_345F&PID_9132&MI_03") => Part::Bulk,
            Some("VID_0000&PID_0005") => {
                self.census.generic += 1;
                return;
            }
            _ => return,
        };
        let node = read(part);
        match part {
            Part::Parent => self.census.parents += 1,
            Part::Hid => self.census.hid += 1,
            Part::Bulk => {
                self.census.bulk += 1;
                if service_is(&node, "libusb0") {
                    self.census.libusb0 += 1;
                }
            }
        }
        self.entries[part as usize] = Some((full_id, node));
    }

    // Keep the pre-existing explicit CLI's census policy separate.
    pub fn legacy_ready(&self) -> bool {
        let c = &self.census;
        (c.parents, c.hid, c.bulk, c.libusb0) == (1, 1, 1, 1)
    }

    pub fn target(&self) -> Result<Target, Blocker> {
        let c = &self.census;
        match (c.parents, c.hid, c.bulk) {
            (0, 0, 0) if c.generic > 0 => return Err(Blocker::DescriptorUnknown),
            (0, 0, 0) => return Err(Blocker::NoDevice),
            (1, 1, 1) => (),
            (1, 0..=1, 0..=1) => return Err(Blocker::DriverUnconfirmed),
            _ => return Err(Blocker::Ambiguous),
        }
        let [
            Some((parent_id, parent)),
            Some((hid_id, hid)),
            Some((bulk_id, bulk)),
        ] = &self.entries
        else {
            return Err(Blocker::InventoryUnknown);
        };
        if hid.parent != Some(parent.id) || bulk.parent != Some(parent.id) {
            return Err(Blocker::Ambiguous);
        }
        if !parent.started
            || !hid.started
            || !bulk.started
            || !service_is(parent, "usbccgp")
            || !service_is(hid, "HidUsb")
            || !service_is(bulk, "libusb0")
        {
            return Err(Blocker::DriverUnconfirmed);
        }
        // A serial-less replacement may reuse all three IDs on the same port.
        // Bind to this arrival too: replug means a new Studio confirmation.
        let arrived = parent
            .arrival
            .filter(|v| *v != 0)
            .ok_or(Blocker::InventoryUnknown)?;
        let mut hash = DefaultHasher::new();
        (parent_id, hid_id, bulk_id, arrived).hash(&mut hash);
        Ok(Target::from_hash(hash.finish()))
    }
}

fn service_is(node: &Node, expected: &str) -> bool {
    node.service
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
}

pub(crate) fn preflight(
    observed: Result<Target, Blocker>,
    check_owner: impl FnOnce() -> Result<(), Blocker>,
) -> Check {
    match observed.and_then(|target| check_owner().map(|_| target)) {
        Ok(target) => Check::Ready { target },
        Err(reason) => Check::Blocked { reason },
    }
}

pub(crate) fn ensure_fresh(until: Option<Instant>) -> Result<(), Blocker> {
    if until.is_some_and(|deadline| Instant::now() >= deadline) {
        Err(Blocker::RecheckRequired)
    } else {
        Ok(())
    }
}

/// The worker owns the application mutex already. Claiming the interface is
/// the authoritative occupancy test; no HID report is sent before the *second*
/// live check. A mismatching replacement cannot be targeted on later reconnect.
pub(crate) fn claim_checked<T>(
    expected: Target,
    until: Option<Instant>,
    mut inspect: impl FnMut() -> Result<Target, Blocker>,
    claim: impl FnOnce() -> Result<T, Blocker>,
) -> Result<T, Blocker> {
    let mut recheck = || {
        if inspect()? != expected {
            return Err(Blocker::RecheckRequired);
        }
        ensure_fresh(until)
    };
    recheck()?;
    let device = claim()?;
    recheck()?;
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // Fixtures contain only invented values, not device paths from the host.
    fn connected(order: &[usize], arrived: u64) -> Inventory {
        let mut items = Inventory::empty();
        for &i in order {
            let (suffix, service) =
                [("", "USBCCGP"), ("&MI_00", "hidusb"), ("&MI_03", "libusb0")][i];
            items.observe(format!(r"USB\VID_345F&PID_9132{suffix}\SAMPLE{i}"), |_| {
                Node {
                    id: 42 + i as u32,
                    parent: (i != 0).then_some(42),
                    service: Some(service.to_owned()),
                    started: true,
                    arrival: (i == 0).then_some(arrived),
                }
            });
        }
        items
    }

    #[test]
    fn no_device_descriptor_problem_wrong_binding_and_duplicates_are_distinct() {
        let mut empty = Inventory::empty();
        empty.observe(r"PCI\VID_345F&PID_9132\IGNORED".into(), |_| unreachable!());
        assert_eq!(empty.target(), Err(Blocker::NoDevice));
        empty.observe(r"USB\VID_0000&PID_0005\GENERIC".into(), |_| unreachable!());
        assert_eq!(empty.target(), Err(Blocker::DescriptorUnknown));
        for order in [&[0, 1][..], &[0, 2], &[0]] {
            assert_eq!(
                connected(order, 1).target(),
                Err(Blocker::DriverUnconfirmed)
            );
        }
        for order in [&[0, 1, 2, 0][..], &[0, 1, 1, 2], &[0, 1, 2, 2], &[1, 2]] {
            assert_eq!(connected(order, 1).target(), Err(Blocker::Ambiguous));
        }
        for i in 0..3 {
            let mut items = connected(&[0, 1, 2], 1);
            items.entries[i].as_mut().unwrap().1.service = Some("Wrong".into());
            assert_eq!(items.target(), Err(Blocker::DriverUnconfirmed));
            let mut inactive = connected(&[0, 1, 2], 1);
            inactive.entries[i].as_mut().unwrap().1.started = false;
            assert_eq!(inactive.target(), Err(Blocker::DriverUnconfirmed));
        }
        let mut orphan = connected(&[0, 1, 2], 1);
        orphan.entries[1].as_mut().unwrap().1.parent = Some(77);
        assert_eq!(orphan.target(), Err(Blocker::Ambiguous));
    }

    #[test]
    fn no_raw_ids_and_no_silent_acceptance_after_replug_at_same_port() {
        let items = connected(&[0, 1, 2], 1);
        assert!(items.legacy_ready());
        let original = items.target().unwrap();
        assert_eq!(connected(&[2, 1, 0], 1).target(), Ok(original));
        assert_ne!(connected(&[0, 1, 2], 2).target(), Ok(original));
        let mut changed = connected(&[0, 1, 2], 1);
        changed.entries[2].as_mut().unwrap().0.push('A');
        assert_ne!(changed.target(), Ok(original));
        let unknown = connected(&[0, 1, 2], 0);
        assert!(unknown.legacy_ready());
        assert_eq!(unknown.target(), Err(Blocker::InventoryUnknown));
        let checked = preflight(Ok(original), || Ok(()));
        assert!(matches!(checked, Check::Ready { .. }));
        assert!(!serde_json::to_string(&checked).unwrap().contains("SAMPLE"));
    }

    #[test]
    fn blocked_or_unknown_occupancy_cannot_return_ready() {
        for reason in [
            Blocker::OfficialRunning,
            Blocker::OfficialUnknown,
            Blocker::InventoryUnknown,
        ] {
            assert_eq!(
                preflight(Err(reason), || unreachable!()),
                Check::Blocked { reason }
            );
        }
        for reason in [Blocker::InterfaceUnavailable, Blocker::OtherOwner] {
            assert_eq!(
                preflight(Ok(Target::from_hash(1)), || Err(reason)),
                Check::Blocked { reason }
            );
        }
    }

    #[test]
    fn claim_checks_freshness_and_identity_on_both_sides_of_the_open() {
        let target = Target::from_hash(1);
        let other = Target::from_hash(2);
        let error = claim_checked(
            target,
            Some(Instant::now()),
            || Ok(target),
            || -> Result<(), _> { unreachable!() },
        );
        assert_eq!(error, Err(Blocker::RecheckRequired));
        let changed = claim_checked(
            target,
            None,
            || Ok(other),
            || -> Result<(), _> { unreachable!() },
        );
        assert_eq!(changed, Err(Blocker::RecheckRequired));
        let busy = claim_checked(
            target,
            None,
            || Ok(target),
            || Err::<(), _>(Blocker::InterfaceUnavailable),
        );
        assert_eq!(busy, Err(Blocker::InterfaceUnavailable));
        for after in [
            Ok(other),
            Err(Blocker::OfficialRunning),
            Err(Blocker::OfficialUnknown),
        ] {
            let mut samples = [Ok(target), after].into_iter();
            let dropped = Cell::new(false);
            struct Open<'a>(&'a Cell<bool>);
            impl Drop for Open<'_> {
                fn drop(&mut self) {
                    self.0.set(true);
                }
            }
            let result = claim_checked(
                target,
                None,
                || samples.next().unwrap(),
                || Ok(Open(&dropped)),
            );
            assert_eq!(
                result.err(),
                Some(after.err().unwrap_or(Blocker::RecheckRequired))
            );
            assert!(dropped.get());
        }
        let mut samples = [Ok(target); 2].into_iter();
        assert_eq!(
            claim_checked(target, None, || samples.next().unwrap(), || Ok(3)),
            Ok(3)
        );
        assert!(samples.next().is_none());
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_platform_has_no_confirmed_output_path() {
        let failure = super::super::Sink::new_usb_confirmed(Target::from_hash(0), Instant::now())
            .err()
            .unwrap();
        assert_eq!(
            failure.get_ref().and_then(|e| e.downcast_ref::<Blocker>()),
            Some(&Blocker::Unsupported)
        );
    }
}
