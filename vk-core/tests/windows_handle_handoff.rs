//! Starts only this test executable. No production launch or credential path.

fn main() {
    #[cfg(windows)]
    fixture::run();
}

#[cfg(windows)]
mod fixture {
    use std::{
        env,
        fs::File,
        io::{self, Read, Write},
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{
            CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE,
            ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_NO_DATA, HANDLE,
            HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::SECURITY_ATTRIBUTES,
        System::{
            Pipes::CreatePipe,
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread,
                STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    };

    const CHILD: &str = "--vk-handoff-fixture-child";
    const MARKER: &[u8; 8] = b"fixture\n";
    const WAIT_MS: u32 = 10_000;

    fn pipe() -> (OwnedHandle, File) {
        let mut read = null_mut();
        let mut write = null_mut();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        // Both handles are fresh; disable inheritance of the write end before any spawn.
        assert_ne!(
            unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) },
            0,
            "{}",
            io::Error::last_os_error()
        );
        let (reader, writer) = unsafe {
            (
                OwnedHandle::from_raw_handle(read),
                File::from_raw_handle(write),
            )
        };
        assert_ne!(
            unsafe { SetHandleInformation(write, HANDLE_FLAG_INHERIT, 0) },
            0
        );
        (reader, writer)
    }

    struct Attributes {
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        // The Win32 buffer must be suitably aligned and outlive DeleteProcThreadAttributeList.
        _storage: Box<[u128]>,
    }

    impl Attributes {
        fn new() -> Self {
            let mut required = 0;
            let probe =
                unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut required) };
            assert_eq!(probe, 0);
            assert_eq!(
                io::Error::last_os_error().raw_os_error(),
                Some(ERROR_INSUFFICIENT_BUFFER as i32)
            );
            assert_ne!(required, 0);
            let mut storage = vec![0_u128; required.div_ceil(size_of::<u128>())].into_boxed_slice();
            let list = storage.as_mut_ptr().cast();
            assert_ne!(
                unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut required) },
                0
            );
            Self {
                list,
                _storage: storage,
            }
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.list) };
        }
    }

    struct Child {
        process: OwnedHandle,
        thread: OwnedHandle,
    }

    impl Child {
        fn spawn(allowed: &OwnedHandle) -> Self {
            let allowlist = [allowed.as_raw_handle()];
            let attributes = Attributes::new();
            // allowlist stays alive until after the attribute list is deleted.
            assert_ne!(
                unsafe {
                    UpdateProcThreadAttribute(
                        attributes.list,
                        0,
                        PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                        allowlist.as_ptr().cast(),
                        size_of_val(&allowlist),
                        null_mut(),
                        null(),
                    )
                },
                0
            );
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attributes.list;
            let executable: Vec<u16> = env::current_exe()
                .expect("fixed fixture executable")
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            // argv[0] is a placeholder. lpApplicationName fixes the executable without PATH/shell.
            let mut command: Vec<u16> = format!("fixture {CHILD} {}", allowlist[0] as usize)
                .encode_utf16()
                .chain([0])
                .collect();
            let mut info = PROCESS_INFORMATION::default();
            let started = unsafe {
                CreateProcessW(
                    executable.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    null(),
                    null(),
                    &startup.StartupInfo,
                    &mut info,
                )
            };
            assert_ne!(started, 0, "{}", io::Error::last_os_error());
            // CreateProcessW success returns exactly one owner for each of these handles.
            unsafe {
                Self {
                    process: OwnedHandle::from_raw_handle(info.hProcess),
                    thread: OwnedHandle::from_raw_handle(info.hThread),
                }
            }
        }

        fn retained(&self, parent_handle: HANDLE) -> bool {
            // Called before ResumeThread. Duplicate rights only on this fixture's own child.
            // The integer can refer to an unrelated object, so compare actual kernel objects.
            match duplicate(self.process.as_raw_handle(), parent_handle) {
                Ok(copy) => unsafe {
                    CompareObjectHandles(parent_handle, copy.as_raw_handle()) != 0
                },
                Err(e) if e.raw_os_error() == Some(ERROR_INVALID_HANDLE as i32) => false,
                Err(e) => panic!("cannot inspect the test child handle: {e}"),
            }
        }

        fn finish(self) {
            assert_eq!(unsafe { ResumeThread(self.thread.as_raw_handle()) }, 1);
            assert_eq!(
                unsafe { WaitForSingleObject(self.process.as_raw_handle(), WAIT_MS) },
                WAIT_OBJECT_0
            );
            let mut exit = 1;
            assert_ne!(
                unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut exit) },
                0
            );
            assert_eq!(
                exit, 0,
                "test child must read exactly the marker and then EOF"
            );
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            let process = self.process.as_raw_handle();
            // Fixture-only fail/timeout cleanup. Never terminate any process we did not create.
            unsafe {
                if WaitForSingleObject(process, 0) == WAIT_TIMEOUT
                    && TerminateProcess(process, 1) != 0
                {
                    WaitForSingleObject(process, WAIT_MS);
                }
            }
        }
    }

    fn duplicate(process: HANDLE, source: HANDLE) -> io::Result<OwnedHandle> {
        let mut copy = null_mut();
        let ok = unsafe {
            DuplicateHandle(
                process,
                source,
                GetCurrentProcess(),
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
        }
    }

    pub fn run() {
        let mut args = env::args().skip(1);
        match args.next().as_deref() {
            Some(CHILD) => {
                let number: usize = args
                    .next()
                    .expect("fixture reader")
                    .parse()
                    .expect("valid handle");
                assert_ne!(number, 0);
                assert!(args.next().is_none());
                // Ask Windows for a new owned handle rather than taking Rust ownership
                // of an integer received from argv. The inherited handle itself is
                // released when this test process exits.
                let copy = duplicate(unsafe { GetCurrentProcess() }, number as HANDLE)
                    .expect("duplicate the fixture's inherited reader");
                let mut reader = File::from(copy);
                let mut bytes = [0_u8; MARKER.len()];
                reader
                    .read_exact(&mut bytes)
                    .expect("read fixed fixture marker");
                assert_eq!(&bytes, MARKER);
                assert_eq!(reader.read(&mut [0_u8]).expect("check EOF"), 0);
            }
            None | Some("explicit_handoff") => test_allowlist(),
            // A filtered cargo test for an unrelated target need not start this custom harness.
            Some(_) => {}
        }
    }

    fn handoff(allowed: &OwnedHandle, excluded: &OwnedHandle, mut writer: File) {
        let child = Child::spawn(allowed);
        assert!(child.retained(allowed.as_raw_handle()));
        assert!(!child.retained(excluded.as_raw_handle()));
        assert!(!child.retained(writer.as_raw_handle()));
        writer.write_all(MARKER).unwrap();
        // Close the write end before letting the child check EOF.
        drop(writer);
        child.finish();
    }

    fn test_allowlist() {
        let (a_read, a_write) = pipe();
        let (b_read, b_write) = pipe();
        // Each child gets a positive control; the other still-inheritable read end must
        // not resolve to its original object in that child, even if the number is reused.
        handoff(&a_read, &b_read, a_write);
        handoff(&b_read, &a_read, b_write);
        drop((a_read, b_read));

        // Abort after creating the child but before handing off a marker. The drop path must
        // dispose of that suspended process and its inherited reader, not just our handles.
        let (reader, mut writer) = pipe();
        let child = Child::spawn(&reader);
        let witness = duplicate(
            unsafe { GetCurrentProcess() },
            child.process.as_raw_handle(),
        )
        .unwrap();
        assert!(child.retained(reader.as_raw_handle()));
        drop((child, reader));
        assert_eq!(
            unsafe { WaitForSingleObject(witness.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
        // After the child exits and the last reader is released, a write must fail.
        // Windows reports an ended pipe (109) or a pipe being closed (232); reject
        // any other error, not just an unexpectedly successful write.
        let error = writer
            .write(MARKER)
            .expect_err("writing without a reader must fail");
        let code = error.raw_os_error().map(|code| code as u32);
        assert!(
            matches!(code, Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA)),
            "expected a closing or ended pipe, got {error}"
        );
        println!("explicit_handoff: two isolated marker readers and suspended abort passed");
    }
}
