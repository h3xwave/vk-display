//! Validated assets are installed only after the UI has approved the full draft.
use super::invalid;
#[cfg(windows)]
use crate::local_file::{AnchoredFile as Destination, StagedFile as SavedPart};
#[cfg(not(windows))]
use std::{fs, path::PathBuf};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};
#[cfg(not(windows))]
type Destination = PathBuf;
#[cfg(not(windows))]
type SavedPart = PathBuf;

#[derive(Default)]
pub struct Asset(Vec<Part>);

struct Part {
    name: String,
    plan: Plan,
    bytes: Vec<u8>,
}

enum Plan {
    Write(Destination),
    #[cfg(windows)]
    Reuse(HeldFile),
}

#[cfg(windows)]
struct HeldFile {
    _parent: Destination,
    _file: File,
}

// Do not follow a replacement symlink or block on a non-file object
// between checking an existing asset and obtaining its read handle.
#[cfg(not(windows))]
pub(super) fn open_ordinary(path: &Path) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, open};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(File::from(open(path, flags, Mode::empty())?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(invalid("请选择普通本地文件"));
        }
        File::open(path)
    }
}

#[cfg(not(windows))]
fn stage_new(path: PathBuf, data: &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let result = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

pub(super) fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x00000100000001b3)
    })
}

impl Asset {
    pub(super) fn plan_file(
        &mut self,
        root: &Path,
        prefix: &str,
        extension: &str,
        bytes: Vec<u8>,
        _block_reuse: bool,
    ) -> io::Result<String> {
        // A fingerprint only chooses a name: equality, not the hash, decides
        // whether an existing asset may be shared by more than one layout.
        let fingerprint = fingerprint(&bytes);
        let name = format!("vk-theme-{prefix}{fingerprint:016x}.{extension}");
        let clash = || invalid("同名本地主题素材内容不匹配，未覆盖");
        if let Some(known) = self.0.iter().find(|part| part.name == name) {
            return if known.bytes == bytes {
                Ok(name)
            } else {
                Err(clash())
            };
        }
        let destination = root.join(&name);
        #[cfg(windows)]
        let destination = Destination::attach(&std::path::absolute(destination)?)?;
        #[cfg(windows)]
        let existing = destination.read_stable();
        #[cfg(not(windows))]
        let existing = fs::symlink_metadata(&destination).and_then(|meta| {
            // The simulator cannot hold a multi-file import stable. Only
            // reuse an identical standalone wallpaper or font, as one regular file.
            if _block_reuse {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Linux 模拟不复用含组件或多项素材的同名文件，请使用干净的配置目录",
                ));
            }
            if !meta.is_file() {
                return Err(invalid("同名本地主题素材不是普通文件，未覆盖"));
            }
            open_ordinary(&destination)
        });
        match existing {
            Ok(mut file) => {
                let meta = file.metadata()?;
                if !meta.is_file() || meta.len() != bytes.len() as u64 {
                    return Err(clash());
                }
                let mut existing = Vec::new();
                (&mut file)
                    .take((bytes.len() + 1) as u64)
                    .read_to_end(&mut existing)?;
                if existing != bytes {
                    return Err(clash());
                }
                #[cfg(windows)]
                self.0.push(Part {
                    name: name.clone(),
                    plan: Plan::Reuse(HeldFile {
                        _parent: destination,
                        _file: file,
                    }),
                    bytes,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.0.push(Part {
                name: name.clone(),
                plan: Plan::Write(destination),
                bytes,
            }),
            Err(e) => return Err(e),
        }
        Ok(name)
    }

    pub(super) fn pending(self) -> Option<Self> {
        (!self.0.is_empty()).then_some(self)
    }

    pub fn save(self) -> io::Result<SavedAsset> {
        let mut batch = SavedAsset {
            created: Vec::with_capacity(self.0.len()),
            #[cfg(windows)]
            reused: Vec::new(),
        };
        for part in self.0 {
            match part.plan {
                #[cfg(windows)]
                Plan::Write(destination) => batch
                    .created
                    .push(destination.stage_new(|file| file.write_all(&part.bytes))?),
                #[cfg(not(windows))]
                Plan::Write(destination) => {
                    batch.created.push(stage_new(destination, &part.bytes)?)
                }
                #[cfg(windows)]
                Plan::Reuse(file) => batch.reused.push(file),
            }
        }
        Ok(batch)
    }
}

/// Newly created files are owned by this transaction until the entire preset
/// is accepted. Cancelling, a later write failure, or rejection drops them.
pub struct SavedAsset {
    created: Vec<SavedPart>,
    // Reused files are held until accept/cancel, but never belong to cleanup.
    #[cfg(windows)]
    reused: Vec<HeldFile>,
}

impl SavedAsset {
    pub fn keep(mut self) {
        #[cfg(windows)]
        for file in self.created.drain(..) {
            file.keep();
        }
        #[cfg(not(windows))]
        self.created.clear();
    }
}

// Windows StagedFile already rolls back by its owned handle.
#[cfg(not(windows))]
impl Drop for SavedAsset {
    fn drop(&mut self) {
        for path in &self.created {
            let _ = fs::remove_file(path);
        }
    }
}
