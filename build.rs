#[path = "build_support/index_reuse.rs"]
mod index_reuse;
#[allow(dead_code)]
#[path = "build_support/lexicon_index.rs"]
mod lexicon_index;
#[allow(dead_code)]
#[path = "build_support/spelling_seed.rs"]
mod spelling_seed;
#[path = "build_support/word_list_links.rs"]
mod word_list_links;

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Supplemental tables also shipped as independently updatable three-column TSV.
const WORD_TABLES: &[&str] = &[
    "data/lexicon/english.tsv",
    "data/lexicon/mixed.tsv",
    "data/lexicon/practical_phrases.tsv",
];
const KAOMOJI_TABLE: &str = "data/lexicon/kaomoji.tsv";

fn main() {
    #[cfg(all(target_os = "linux", feature = "linux-ibus"))]
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        build_ibus_frontend();
    }
    use sha2::{Digest, Sha256};
    let spoken_table = "data/spoken_ranking/word-diversity.bin";
    println!("cargo:rerun-if-changed={spoken_table}");
    let spoken_table = std::fs::read(spoken_table).expect("read SUBTLEX-CH ranking table");
    assert_eq!(
        format!("{:x}", Sha256::digest(&spoken_table)),
        "a8f63e844690609baad348f6503758e4449944d883c19e68e6d5ca5574676dc7",
        "SUBTLEX-CH ranking table changed"
    );
    let read = |path: &str| {
        println!("cargo:rerun-if-changed={path}");
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))
    };
    let tables: Vec<_> = WORD_TABLES.iter().map(|path| read(path)).collect();
    let emoticons = read(KAOMOJI_TABLE);
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let inputs: &[&[u8]] = &[
        include_bytes!("build.rs"),
        include_bytes!("build_support/index_reuse.rs"),
        include_bytes!("build_support/lexicon_index.rs"),
        include_bytes!("build_support/spelling_seed.rs"),
        include_bytes!("build_support/word_list_links.rs"),
        flower_dict::DEFAULT_TSV.as_bytes(),
        flower_dict::COMMON_USAGE_PAIRS.as_bytes(),
        flower_dict::EVERYDAY_TSV.as_bytes(),
        &spoken_table,
        emoticons.as_bytes(),
    ];
    index_reuse::build(
        &output,
        inputs
            .iter()
            .copied()
            .chain(tables.iter().map(String::as_bytes)),
        || generate_index(&output, &tables, &emoticons),
    );
    build_resources();
}

fn generate_index(output: &Path, tables: &[String], emoticons: &str) {
    use sha2::{Digest, Sha256};
    let mut entries =
        lexicon_index::parse(flower_dict::DEFAULT_TSV).expect("parse builtin dictionary");
    lexicon_index::classify(
        &mut entries,
        flower_dict::COMMON_USAGE_PAIRS,
        flower_dict::EVERYDAY_TSV,
    );
    // Project-maintained Latin and mixed-language rows plus the emoticon table
    // live beside the generated dictionary. They are merged after `classify`,
    // so no emoticon row can inherit the everyday-phrase prior, and only the
    // emoticon table carries the flag the runtime filters and scores with.
    for (table, text) in WORD_TABLES.iter().zip(tables) {
        let supplemental =
            lexicon_index::parse(text).unwrap_or_else(|e| panic!("parse {table}: {e:?}"));
        lexicon_index::merge(&mut entries, supplemental);
    }
    let mut emoticons = lexicon_index::parse(emoticons).expect("parse builtin emoticon table");
    lexicon_index::tag_emoji(&mut emoticons);
    lexicon_index::merge(&mut entries, emoticons);
    // Weak lexical adjacency evidence only; ignore weights and never label this
    // list as corpus frequency. Select by distinct-word support, not Unicode
    // position; duplicate polyphonic rows do not inflate lexical evidence.
    let links = word_list_links::select(flower_dict::DEFAULT_TSV, 65536);
    std::fs::write(output.join("word-list-links.rs"), format!("&{links:?}"))
        .expect("write bounded word-list adjacency prior");
    {
        let mut keys: Vec<_> = entries.keys().collect();
        keys.sort();
        let seed = spelling_seed::encode(keys.iter().flat_map(|key| {
            entries[*key]
                .iter()
                .map(|entry| (entry.reading.as_str(), entry.text.as_str(), entry.weight))
        }));
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&seed, 9);
        std::fs::write(output.join("builtin-spelling.tsv"), &seed)
            .expect("write builtin raw spelling seed");
        std::fs::write(output.join("builtin-spelling.zlib"), &compressed)
            .expect("write builtin spelling seed");
        let digest: [u8; 32] = Sha256::digest(&seed).into();
        std::fs::write(
            output.join("builtin-spelling.rs"),
            format!(
                "const BUILTIN_SPELLING_SIZE: usize = {};\nconst BUILTIN_SPELLING_SHA256: [u8; 32] = {:?};\n",
                seed.len(), digest
            ),
        )
        .expect("write builtin spelling seed identity");
        println!(
            "cargo:warning=builtin spelling seed: {} rows, {} bytes, {} compressed bytes, sha256 {:x}",
            seed.iter().filter(|&&byte| byte == b'\n').count(),
            seed.len(),
            compressed.len(),
            Sha256::digest(&seed)
        );
    }
    let bytes = lexicon_index::encode(&entries);
    std::fs::write(output.join("builtin-dictionary.idx"), &bytes).expect("write builtin index");
    println!(
        "cargo:warning=builtin index: {} keys, {} entries, {} bytes, sha256 {:x}",
        entries.len(),
        entries.values().map(Vec::len).sum::<usize>(),
        bytes.len(),
        Sha256::digest(&bytes)
    );
    println!(
        "cargo:warning=builtin TSV source sha256 {:x}; all exact/initial buckets and trie nodes round-trip verified",
        Sha256::digest(flower_dict::DEFAULT_TSV.as_bytes())
    );
}

fn build_resources() {
    println!("cargo:rerun-if-changed=build_support/index_reuse.rs");
    println!("cargo:rerun-if-changed=build_support/lexicon_index.rs");
    println!("cargo:rerun-if-changed=build_support/spelling_seed.rs");
    println!("cargo:rerun-if-changed=build_support/word_list_links.rs");
    for file in [
        "assets/flower.rc",
        "assets/flower.ico",
        "assets/flower-settings.rc",
        "assets/flower-settings.manifest",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    for name in [
        "RC",
        "WindowsSdkVerBinPath",
        "WindowsSdkDir",
        "ProgramFiles(x86)",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "Flower Windows resources currently require an MSVC target"
    );
    let compiler = find_resource_compiler().expect(
        "Windows SDK rc.exe was not found; install a Windows SDK or set RC to its absolute path",
    );
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("flower.res");
    let status = Command::new(&compiler)
        .current_dir(&root)
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg(root.join("assets/flower.rc"))
        .status()
        .unwrap_or_else(|error| panic!("could not execute {}: {error}", compiler.display()));
    assert!(status.success(), "Windows icon resource compilation failed");
    println!("cargo:rustc-link-arg-cdylib={}", resource.display());
    println!("cargo:rustc-link-arg-bins={}", resource.display());
    // Visual styles and DPI awareness belong only to the standalone settings
    // executable. Never attach this application manifest to the TSF host DLL.
    let manifest_resource =
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("flower-settings.res");
    let status = Command::new(&compiler)
        .current_dir(&root)
        .arg("/nologo")
        .arg("/fo")
        .arg(&manifest_resource)
        .arg(root.join("assets/flower-settings.rc"))
        .status()
        .unwrap_or_else(|error| panic!("could not execute {}: {error}", compiler.display()));
    assert!(
        status.success(),
        "Settings manifest resource compilation failed"
    );
    println!(
        "cargo:rustc-link-arg-bin=flower-settings={}",
        manifest_resource.display()
    );
}

#[cfg(all(target_os = "linux", feature = "linux-ibus"))]
fn build_ibus_frontend() {
    println!("cargo:rerun-if-changed=linux/ibus.c");
    let spec = pkg_config::Config::new()
        .atleast_version("1.5.26")
        .cargo_metadata(false)
        .probe("ibus-1.0")
        .expect("install the IBus development package (libibus-1.0-dev on Debian/Ubuntu)");
    cc::Build::new()
        .file("linux/ibus.c")
        .includes(spec.include_paths)
        .compile("flower_ibus_native");
    // The libraries must follow the native archive that references them.
    for path in spec.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for lib in spec.libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}

fn find_resource_compiler() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC") {
        // An explicit override must not silently fall back to another SDK.
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    for directory in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let path = directory.join("rc.exe");
        if path.is_file() {
            return Some(path);
        }
    }
    let host_arch = if env::var("HOST").ok()?.starts_with("x86_64") {
        "x64"
    } else {
        "x86"
    };
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let path = PathBuf::from(bin).join(host_arch).join("rc.exe");
        if path.is_file() {
            return Some(path);
        }
    }
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("ProgramFiles(x86)")
                .map(|programs| PathBuf::from(programs).join("Windows Kits/10"))
        })?;
    newest_sdk_compiler(&sdk.join("bin"), host_arch)
}

fn newest_sdk_compiler(bin: &Path, host_arch: &str) -> Option<PathBuf> {
    let mut candidates: Vec<_> = std::fs::read_dir(bin)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let version: Vec<u32> = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            let compiler = entry.path().join(host_arch).join("rc.exe");
            compiler.is_file().then_some((version, compiler))
        })
        .collect();
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates.pop().map(|(_, path)| path)
}
