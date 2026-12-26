//! Offline full-dictionary snapshots. The checksum detects accidental damage.
//! The payload is plain local JSON and may contain sensitive history.
use super::{
    atomic_create, atomic_write, checked_path, decode_dictionary, encode_dictionary, read_bounded,
    read_limited, supported_link, DictionaryError, DictionaryStore, UserDictionary, MAX_FILE_BYTES,
    NEXT_TEMP,
};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

const MAGIC: &[u8] = b"Flower dictionary backup v1\n";
const HEADER_LEN: usize = MAGIC.len() + 64 + 1;

fn write_backup(path: &Path, payload: &[u8]) -> Result<(), DictionaryError> {
    let mut bytes = Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(format!("{:x}\n", Sha256::digest(payload)).as_bytes());
    bytes.extend_from_slice(payload);
    atomic_create(path, &bytes)
}

fn read_backup(path: &Path) -> Result<UserDictionary, DictionaryError> {
    let bytes = read_limited(&checked_path(path)?, MAX_FILE_BYTES + HEADER_LEN)?;
    if !bytes.starts_with(MAGIC) || bytes.get(HEADER_LEN - 1) != Some(&b'\n') {
        return Err(DictionaryError::InvalidData);
    }
    let payload = &bytes[HEADER_LEN..];
    let digest = format!("{:x}", Sha256::digest(payload));
    if &bytes[MAGIC.len()..HEADER_LEN - 1] != digest.as_bytes() {
        return Err(DictionaryError::BackupMismatch);
    }
    decode_dictionary(payload)
}

fn recovery_path(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let mut name = path.as_os_str().to_owned();
    name.push(format!(
        ".before-restore-{stamp}-{}-{}.flowerbak",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(name)
}

impl DictionaryStore {
    /// Copy all saved dictionary data, including paused history and inactive
    /// domains, without migrating the live dictionary or replacing any file.
    pub fn backup(&self, destination: &Path) -> Result<(), DictionaryError> {
        let bytes = self
            .saved_bytes()?
            .ok_or(DictionaryError::MissingDictionary)?;
        decode_dictionary(&bytes)?;
        write_backup(destination, &bytes)
    }

    /// Inspect an archive without loading, locking or editing the live store.
    pub fn inspect_backup(source: &Path) -> Result<UserDictionary, DictionaryError> {
        read_backup(source)
    }

    /// Replace this store after validating the supplied backup and saving a
    /// separate recovery copy. The caller must obtain explicit confirmation.
    /// Return None for the first install, where there was no store to preserve.
    pub fn restore_backup(&self, source: &Path) -> Result<Option<PathBuf>, DictionaryError> {
        self.restore_snapshot(read_backup(source)?)
    }

    // Apply exactly the snapshot previewed in the settings dialog. Reopening
    // its path after confirmation could restore a different archive.
    pub(crate) fn restore_snapshot(
        &self,
        mut incoming: UserDictionary,
    ) -> Result<Option<PathBuf>, DictionaryError> {
        incoming.word_links.retain(supported_link);
        self.with_write_lock(|path| {
            let original = match read_bounded(path) {
                Ok(bytes) => Some(bytes),
                Err(DictionaryError::Io(e)) if e.kind() == io::ErrorKind::NotFound => None,
                Err(err) => return Err(err),
            };
            // Never import the source machine's generation. Even a fresh
            // target may have workers using the missing-file generation 0.
            let generation = match &original {
                Some(bytes) => decode_dictionary(bytes)?.generation,
                None => 0,
            };
            incoming.generation = generation
                .checked_add(1)
                .ok_or(DictionaryError::GenerationExhausted)?;
            let bytes = encode_dictionary(&incoming)?;
            let recovery = match original {
                Some(original) => {
                    let recovery = recovery_path(path);
                    write_backup(&recovery, &original)?;
                    Some(recovery)
                }
                None => None,
            };
            atomic_write(path, &bytes)?;
            Ok(recovery)
        })
    }
}
