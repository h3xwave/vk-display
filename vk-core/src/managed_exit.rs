//! A fixed-size receipt for an opt-in managed demo. It is only sent through
//! that child's private stdout pipe, never through IPC, diagnostics or logs.

pub const OPT_IN_ENV: &str = "VK_DISPLAY_STUDIO_OBSERVE_DEMO_EXIT";
pub const PANIC_CODE: u8 = 79;
const PREFIX: &[u8] = b"VK-DEMO-PANIC/1:";
pub const RECEIPT_SIZE: usize = PREFIX.len() + 32;

pub fn panic_receipt(instance: &str) -> Option<[u8; RECEIPT_SIZE]> {
    if instance.len() != 32
        || !instance
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut receipt = [0; RECEIPT_SIZE];
    receipt[..PREFIX.len()].copy_from_slice(PREFIX);
    receipt[PREFIX.len()..].copy_from_slice(instance.as_bytes());
    Some(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_valid_launch_instance_can_enter_a_fixed_receipt() {
        let instance = "01".repeat(16);
        let receipt = panic_receipt(&instance).unwrap();
        assert_eq!(&receipt[..PREFIX.len()], PREFIX);
        assert_eq!(&receipt[PREFIX.len()..], instance.as_bytes());
        assert!(panic_receipt("a path/profile.toml").is_none());
        assert!(panic_receipt(&"A".repeat(32)).is_none());
        assert_ne!(Some(receipt), panic_receipt(&"0".repeat(32)));
    }
}
