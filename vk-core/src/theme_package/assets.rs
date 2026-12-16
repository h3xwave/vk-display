//! Validated assets are installed only after the UI has approved the full draft.
use super::{invalid, write_new};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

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
    _parent: crate::local_file::AnchoredFile,
    _file: File,
}

enum Destination {
    Ordinary(PathBuf),
    #[cfg(windows)]
    Workspace(crate::local_file::AnchoredFile),
    #[cfg(not(windows))]
    Workspace(PathBuf),
}

impl Destination {
    fn new(path: PathBuf, workspace: bool) -> io::Result<Self> {
        #[cfg(windows)]
        if workspace {
            return crate::local_file::AnchoredFile::attach(&std::path::absolute(path)?)
                .map(Self::Workspace);
        }
        #[cfg(not(windows))]
        if workspace {
            return Ok(Self::Workspace(path));
        }
        Ok(Self::Ordinary(path))
    }

    fn read(&self) -> io::Result<File> {
        match self {
            Self::Ordinary(path) => {
                if !fs::symlink_metadata(path)?.is_file() {
                    return Err(invalid("同名本地主题素材不是普通文件，未覆盖"));
                }
                File::open(path)
            }
            #[cfg(windows)]
            Self::Workspace(path) => path.read_stable(),
            #[cfg(not(windows))]
            Self::Workspace(path) => fs::symlink_metadata(path).and_then(|_| {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Linux 模拟不复用同名 V2 素材，请使用干净的配置目录",
                ))
            }),
        }
    }

    fn save(self, data: &[u8]) -> io::Result<SavedPart> {
        let ordinary = |path: PathBuf| {
            write_new(&path, |file| file.write_all(data))?;
            Ok(SavedPart::Ordinary(path))
        };
        match self {
            Self::Ordinary(path) => ordinary(path),
            #[cfg(not(windows))]
            Self::Workspace(path) => ordinary(path),
            #[cfg(windows)]
            Self::Workspace(path) => path
                .stage_new(|file| file.write_all(data))
                .map(SavedPart::Workspace),
        }
    }
}

impl Asset {
    pub(super) fn plan_file(
        &mut self,
        root: &Path,
        prefix: &str,
        extension: &str,
        bytes: Vec<u8>,
        workspace: bool,
    ) -> io::Result<String> {
        // A fingerprint only chooses a name: equality, not the hash, decides
        // whether an existing asset may be shared by more than one layout.
        let fingerprint = bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x00000100000001b3)
        });
        let name = format!("vk-theme-{prefix}{fingerprint:016x}.{extension}");
        let clash = || invalid("同名本地主题素材内容不匹配，未覆盖");
        if let Some(known) = self.0.iter().find(|part| part.name == name) {
            return if known.bytes == bytes {
                Ok(name)
            } else {
                Err(clash())
            };
        }
        let destination = Destination::new(root.join(&name), workspace)?;
        match destination.read() {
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
                if let Destination::Workspace(parent) = destination {
                    self.0.push(Part {
                        name: name.clone(),
                        plan: Plan::Reuse(HeldFile {
                            _parent: parent,
                            _file: file,
                        }),
                        bytes,
                    });
                }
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
                Plan::Write(destination) => batch.created.push(destination.save(&part.bytes)?),
                #[cfg(windows)]
                Plan::Reuse(file) => batch.reused.push(file),
            }
        }
        Ok(batch)
    }
}

enum SavedPart {
    Ordinary(PathBuf),
    #[cfg(windows)]
    Workspace(crate::local_file::StagedFile),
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
        for part in self.created.drain(..) {
            if let SavedPart::Workspace(file) = part {
                file.keep();
            }
        }
        self.created.clear();
    }
}

impl Drop for SavedAsset {
    fn drop(&mut self) {
        for part in &self.created {
            match part {
                SavedPart::Ordinary(path) => {
                    let _ = fs::remove_file(path);
                }
                #[cfg(windows)]
                SavedPart::Workspace(_) => {} // The owned native handle rolls back on drop.
            }
        }
    }
}
