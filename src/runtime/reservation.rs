//! Hold a key while receiving a request, without keeping a SQLite writer open.
//! File locks survive neither process death nor cancellation. The empty sidecars
//! stay in place to keep all competing opens on the same inode.
use super::{Runtime, sha256};
use anyhow::{Result, anyhow};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions, TryLockError},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct Reservations(Mutex<HashSet<String>>);

pub struct Reservation {
    local: Arc<Reservations>,
    key: String,
    file: Option<File>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        drop(self.file.take());
        self.local.0.lock().unwrap().remove(&self.key);
    }
}

impl Runtime {
    pub(crate) fn reserve(&self, key: &str) -> Result<Option<Reservation>> {
        if !self.reservations.0.lock().unwrap().insert(key.to_owned()) {
            return Ok(None);
        }
        let mut guard = Reservation {
            local: self.reservations.clone(),
            key: key.to_owned(),
            file: None,
        };
        let db = self.db.lock().map_err(|_| anyhow!("Store unavailable"))?;
        if let Some(path) = db.path().filter(|s| !s.is_empty()) {
            let digest = sha256(&serde_json::to_vec(&(path, self.scope_key(), key))?);
            let lock = Path::new(path).with_file_name(format!(".orb-{digest}.lock"));
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(lock)?;
            match file.try_lock() {
                Ok(()) => guard.file = Some(file),
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        Ok(Some(guard))
    }
}
