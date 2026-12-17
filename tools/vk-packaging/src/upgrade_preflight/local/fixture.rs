use super::*;
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
pub(crate) struct Fixture {
    pub paths: BTreeMap<String, Kind>,
    pub volumes: BTreeMap<String, String>,
    pub aliases: BTreeMap<String, String>,
    pub calls: RefCell<Vec<(&'static str, String)>>,
    pub deny: Option<&'static str>,
}

impl Fixture {
    pub fn local() -> Self {
        let mut fs = Self::default();
        fs.volumes.insert("c:".into(), "disk0".into());
        fs.add(r"C:\", Kind::Directory);
        fs
    }
    pub fn add(&mut self, path: &str, kind: Kind) {
        let mut item = windows_path(path, "fixture").unwrap();
        self.paths.insert(folded(&item), kind);
        while item.len() > 3 {
            item.truncate(parent(&item).len());
            self.paths.entry(folded(&item)).or_insert(Kind::Directory);
        }
    }
    pub fn remove(&mut self, path: &str) {
        self.paths
            .remove(&folded(&windows_path(path, "fixture").unwrap()));
    }
    pub fn record(&self, call: &'static str, path: &str) -> Result<()> {
        self.calls.borrow_mut().push((call, path.to_owned()));
        ensure!(self.deny != Some(call), "permission denied");
        Ok(())
    }
}
impl Metadata for Fixture {
    fn volume(&self, drive: &str) -> Result<String> {
        self.record("volume", drive)?;
        self.volumes
            .get(&folded(drive))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("not local"))
    }
    fn kind(&self, path: &str) -> Result<Option<Kind>> {
        self.record("kind", path)?;
        Ok(self.paths.get(&folded(path)).copied())
    }
    fn long_path(&self, path: &str) -> Result<String> {
        self.record("long_path", path)?;
        Ok(self
            .aliases
            .get(&folded(path))
            .cloned()
            .unwrap_or_else(|| path.to_owned()))
    }
    fn is_empty(&self, path: &str) -> Result<bool> {
        self.record("is_empty", path)?;
        Ok(!self
            .paths
            .keys()
            .any(|p| p.len() > 3 && parent(p) == folded(path)))
    }
}
