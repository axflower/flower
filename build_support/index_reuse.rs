//! Opt-in reuse of target-independent output. Only a fresh build with
//! FLOWER_INDEX_SHA256=record prints a pin. Supply that trusted pin separately
//! from FLOWER_INDEX_DIR on later builds. Never trust metadata in that directory.
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

const FILES: [&str; 5] = [
    "word-list-links.rs",
    "builtin-spelling.tsv",
    "builtin-spelling.zlib",
    "builtin-spelling.rs",
    "builtin-dictionary.idx",
];

pub fn build<'a>(out: &Path, inputs: impl Iterator<Item = &'a [u8]>, generate: impl FnOnce()) {
    println!("cargo:rerun-if-env-changed=FLOWER_INDEX_DIR");
    println!("cargo:rerun-if-env-changed=FLOWER_INDEX_SHA256");
    let Ok(pin) = env::var("FLOWER_INDEX_SHA256") else {
        return generate();
    };
    let Ok(key) = input_key(inputs) else {
        return generate();
    };
    if pin == "record" {
        generate();
        if let Ok((digest, _)) = snapshot(out, key) {
            println!(
                "cargo:warning=FLOWER_INDEX_SHA256={digest} OUT_DIR={}",
                out.display()
            );
        }
        return;
    }
    if let Some(dir) = env::var_os("FLOWER_INDEX_DIR") {
        if restore(Path::new(&dir), out, key, &pin) {
            println!("cargo:warning=reused verified lexicon {pin}");
            return;
        }
    }
    generate();
}

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn input_key<'a>(inputs: impl Iterator<Item = &'a [u8]>) -> io::Result<Sha256> {
    let mut hash = Sha256::new();
    // Keep resolved dependency versions and checksums, ignoring only our own
    // version so packaging another patch does not invalidate an identical index.
    for path in ["Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={path}");
        let mut own = false;
        for line in fs::read_to_string(path)?.lines() {
            if line.starts_with("name = ") {
                own = line == "name = \"flower\"";
            }
            if own && line.starts_with("version = ") {
                own = false;
                continue;
            }
            field(&mut hash, line.as_bytes());
        }
    }
    for bytes in inputs {
        field(&mut hash, bytes);
    }
    Ok(hash)
}

fn snapshot(dir: &Path, mut hash: Sha256) -> io::Result<(String, Vec<Vec<u8>>)> {
    let mut remaining = 512 * 1024 * 1024u64;
    let mut files = Vec::new();
    for name in FILES {
        let file = fs::File::open(dir.join(name))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > remaining {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(meta.len() + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != meta.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        remaining -= meta.len();
        field(&mut hash, name.as_bytes());
        field(&mut hash, &bytes);
        files.push(bytes);
    }
    Ok((format!("{:x}", hash.finalize()), files))
}

fn restore(dir: &Path, out: &Path, key: Sha256, pin: &str) -> bool {
    if !dir.is_absolute() || pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok((digest, files)) = snapshot(dir, key) else {
        return false;
    };
    // Even the .rs files must be verified before writing anything. Write exactly
    // the authenticated buffers, never re-open a potentially changed source.
    digest.eq_ignore_ascii_case(pin)
        && FILES
            .iter()
            .zip(files)
            .all(|(name, bytes)| fs::write(out.join(name), bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_requires_matching_sources_and_every_output() {
        let base = env::temp_dir().join(format!("flower-index-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let out = base.join("target");
        fs::create_dir(&out).unwrap();
        for name in FILES {
            fs::write(base.join(name), name).unwrap();
        }
        fs::write(base.join("flower.res"), b"host").unwrap();
        fs::write(out.join("flower.res"), b"target").unwrap();
        let key = input_key(["ab", "c"].iter().map(|s| s.as_bytes())).unwrap();
        let different = input_key(["a", "bc"].iter().map(|s| s.as_bytes())).unwrap();
        let (pin, _) = snapshot(&base, key.clone()).unwrap();
        assert!(!restore(&base, &out, different, &pin));
        assert!(!restore(&base, &out, key.clone(), "bad"));
        for name in FILES {
            let path = base.join(name);
            fs::remove_file(&path).unwrap();
            assert!(!restore(&base, &out, key.clone(), &pin));
            fs::write(&path, vec![b'x'; name.len()]).unwrap();
            assert!(!restore(&base, &out, key.clone(), &pin));
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
            fs::write(path, name).unwrap();
        }
        assert!(restore(&base, &out, key, &pin));
        for name in FILES {
            assert_eq!(fs::read(out.join(name)).unwrap(), name.as_bytes());
        }
        assert_eq!(fs::read(out.join("flower.res")).unwrap(), b"target");
        fs::remove_dir_all(base).unwrap();
    }
}
