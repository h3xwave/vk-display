use crate::service::{self, Options};
use std::{
    env,
    error::Error,
    fmt,
    io::{self, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use vk_core::managed_exit::{OPT_IN_ENV, RECEIPT_SIZE, panic_receipt};

#[derive(Clone, Default)]
pub(crate) struct StopWitness(Arc<AtomicBool>);

pub(crate) fn disarm(witness: Option<&StopWitness>) {
    if let Some(witness) = witness {
        witness.0.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub(crate) struct ObservedPanic(bool);

impl ObservedPanic {
    pub(crate) fn reported(&self) -> bool {
        self.0
    }
}

impl fmt::Display for ObservedPanic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("managed demo exited after a panic")
    }
}

impl Error for ObservedPanic {}

fn receipt_for(
    options: &Options,
    enabled: bool,
    instance: Option<&str>,
) -> Option<[u8; RECEIPT_SIZE]> {
    if enabled && options.demo && !options.usb && !options.boot_profile && options.config.is_some()
    {
        instance.and_then(panic_receipt)
    } else {
        None
    }
}

fn run_observed<T>(
    receipt: &[u8; RECEIPT_SIZE],
    run: impl FnOnce(StopWitness) -> T,
    emit: impl FnOnce(&[u8]) -> io::Result<()>,
) -> Result<T, ObservedPanic> {
    let stopping = StopWitness::default();
    match catch_unwind(AssertUnwindSafe(|| run(stopping.clone()))) {
        Ok(result) => Ok(result),
        Err(_panic) => {
            // Report only a positively observed top-level unwind. In
            // particular, a failed startup or intentional exit that panics
            // during cleanup does not qualify. Never resume daemon work.
            let active = !stopping.0.swap(true, Ordering::AcqRel);
            Err(ObservedPanic(active && emit(receipt).is_ok()))
        }
    }
}

pub(crate) fn run(options: Options) -> Result<(), Box<dyn Error>> {
    let opted_in = env::var_os(OPT_IN_ENV).is_some_and(|value| value == "1");
    let instance = env::var(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV).ok();
    if let Some(receipt) = receipt_for(&options, opted_in, instance.as_deref()) {
        run_observed(
            &receipt,
            |witness| service::run(options, Some(witness)),
            |bytes| {
                let mut out = io::stdout().lock();
                out.write_all(bytes)?;
                out.flush()
            },
        )??;
    } else {
        service::run(options, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_managed_demo_with_a_profile_can_emit_the_receipt() {
        let id = "3".repeat(32);
        let mut options = Options {
            demo: true,
            config: Some("one.toml".into()),
            ..Options::default()
        };
        assert!(receipt_for(&options, true, Some(&id)).is_some());
        assert!(receipt_for(&options, false, Some(&id)).is_none());
        assert!(receipt_for(&options, true, None).is_none());
        options.usb = true;
        assert!(receipt_for(&options, true, Some(&id)).is_none());
        options.usb = false;
        options.boot_profile = true;
        assert!(receipt_for(&options, true, Some(&id)).is_none());
        options.boot_profile = false;
        options.demo = false;
        assert!(receipt_for(&options, true, Some(&id)).is_none());
        options.demo = true;
        options.config = None;
        assert!(receipt_for(&options, true, Some(&id)).is_none());
    }

    #[test]
    fn report_is_emitted_once_for_an_unwind_but_never_for_normal_or_intended_stop() {
        let receipt = panic_receipt(&"1".repeat(32)).unwrap();
        let nothing = |_: &[u8]| panic!("no receipt should be sent");
        for result in [Ok(()), Err(io::Error::other("ordinary failure"))] {
            let normal_success = result.is_ok();
            assert_eq!(
                run_observed(&receipt, |_| result, nothing).unwrap().is_ok(),
                normal_success
            );
        }
        let mut captured = Vec::new();
        let error = run_observed::<()>(
            &receipt,
            |_| panic!("synthetic unwind"),
            |bytes| {
                captured.extend_from_slice(bytes);
                Ok(())
            },
        );
        assert!(error.unwrap_err().reported());
        assert_eq!(captured, receipt);
        let error = run_observed::<()>(
            &receipt,
            |stop| {
                disarm(Some(&stop));
                panic!("synthetic cleanup unwind");
            },
            nothing,
        );
        assert!(!error.unwrap_err().reported());
        let error = run_observed::<()>(
            &receipt,
            |_| panic!("synthetic unwind"),
            |_| Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed")),
        );
        assert!(!error.unwrap_err().reported());
    }
}
