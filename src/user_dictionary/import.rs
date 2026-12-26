//! TSV validation and transactional imports. A preview owns the parsed
//! entries, not the path, so replacing a file cannot change a reviewed batch.
use super::{
    checked_path, decode_dictionary, encode_dictionary, normalize_pair, read_bounded,
    validate_domain, DictionaryEntry, DictionaryError, DictionaryStore, DomainDictionary,
    UserDictionary, MAX_RECORDS,
};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub rows: usize,
    pub duplicates: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
}

impl ImportReport {
    pub fn changed(self) -> bool {
        self.added > 0 || self.updated > 0
    }
}

impl std::fmt::Display for ImportReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "数据 {} 行，重复 {} 行，新增 {} 条，更新 {} 条，未变 {} 条。",
            self.rows, self.duplicates, self.added, self.updated, self.unchanged
        )
    }
}

struct Batch {
    domain: Option<String>,
    entries: BTreeMap<(String, String), u32>,
    rows: usize,
}

pub struct ImportPreview {
    batch: Batch,
    store_path: std::path::PathBuf,
    generation: u64,
    domain_enabled: Option<bool>,
    report: ImportReport,
}

impl ImportPreview {
    pub fn report(&self) -> ImportReport {
        self.report
    }

    /// None for personal entries or a new domain.
    pub fn existing_domain_enabled(&self) -> Option<bool> {
        self.domain_enabled
    }
}

impl Batch {
    fn read(path: &Path, domain: Option<&str>) -> Result<Self, DictionaryError> {
        if let Some(name) = domain {
            validate_domain(name)?;
        }
        let bytes = read_bounded(&checked_path(path)?)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| DictionaryError::InvalidTsv {
            line: 1 + bytes[..e.valid_up_to()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count(),
            reason: "请将文件保存为 UTF-8。",
        })?;
        let mut entries = BTreeMap::new();
        let mut rows = 0usize;
        for (index, line) in text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .lines()
            .enumerate()
        {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            rows += 1;
            if rows > MAX_RECORDS {
                return Err(DictionaryError::LimitExceeded);
            }
            let invalid = |reason| DictionaryError::InvalidTsv {
                line: index + 1,
                reason,
            };
            let mut fields = line.split('\t');
            let (Some(reading), Some(word), Some(value), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid("需要拼音、汉字、权重三列，用 Tab 分隔。"));
            };
            let pinyin = normalize_pair(reading, word).map_err(|_| {
                invalid("请检查汉字和小写拼音，按一字一音节用空格或英文单引号分隔。")
            })?;
            let weight = value
                .parse::<u32>()
                .ok()
                .filter(|w| *w != 0 && !value.starts_with('+'))
                .ok_or_else(|| invalid("权重应为 1 到 4294967295 之间的整数。"))?;
            entries.insert((pinyin, word.to_owned()), weight);
        }
        if rows == 0 {
            return Err(DictionaryError::EmptyTsv);
        }
        Ok(Self {
            domain: domain.map(str::to_owned),
            entries,
            rows,
        })
    }

    fn merge(&self, data: &mut UserDictionary) -> ImportReport {
        let target = match &self.domain {
            None => &mut data.entries,
            Some(name) => {
                let group = match data.domains.iter().position(|d| d.name == *name) {
                    Some(i) => i,
                    None => {
                        data.domains.push(DomainDictionary {
                            name: name.clone(),
                            enabled: false,
                            entries: Vec::new(),
                        });
                        data.domains.len() - 1
                    }
                };
                &mut data.domains[group].entries
            }
        };
        let mut merged: BTreeMap<_, _> = target
            .drain(..)
            .map(|e| ((e.pinyin, e.text), e.weight))
            .collect();
        let mut report = ImportReport {
            rows: self.rows,
            duplicates: self.rows - self.entries.len(),
            ..Default::default()
        };
        for (pair, &weight) in &self.entries {
            match merged.insert(pair.clone(), weight) {
                None => report.added += 1,
                Some(old) if old == weight => report.unchanged += 1,
                Some(_) => report.updated += 1,
            }
        }
        *target = merged
            .into_iter()
            .map(|((pinyin, text), weight)| DictionaryEntry {
                pinyin,
                text,
                weight,
            })
            .collect();
        report
    }
}

impl DictionaryStore {
    /// Apply the normal record and byte limits in memory, without creating a
    /// dictionary or triggering a migration of the existing one.
    pub fn preview_import(
        &self,
        path: &Path,
        domain: Option<&str>,
    ) -> Result<ImportPreview, DictionaryError> {
        let batch = Batch::read(path, domain)?;
        let mut data = match self.saved_bytes()? {
            Some(bytes) => decode_dictionary(&bytes)?,
            None => UserDictionary::default(),
        };
        let generation = data.generation;
        let domain_enabled = batch.domain.as_ref().and_then(|name| {
            data.domains
                .iter()
                .find(|d| d.name == *name)
                .map(|d| d.enabled)
        });
        let report = batch.merge(&mut data);
        if report.changed() {
            data.generation = generation
                .checked_add(1)
                .ok_or(DictionaryError::GenerationExhausted)?;
            encode_dictionary(&data)?;
        }
        Ok(ImportPreview {
            batch,
            store_path: checked_path(self.path())?.to_path_buf(),
            generation,
            domain_enabled,
            report,
        })
    }

    /// Merge the reviewed entries under the normal store lock. A management
    /// edit since the preview invalidates the review, but fresh learning is
    /// preserved and the entire merged dictionary is validated again.
    pub fn apply_import(&self, preview: ImportPreview) -> Result<ImportReport, DictionaryError> {
        if *checked_path(self.path())? != *preview.store_path {
            return Err(DictionaryError::StaleImport);
        }
        self.update(true, |data| {
            if data.generation != preview.generation || preview.batch.merge(data) != preview.report
            {
                return Err(DictionaryError::StaleImport);
            }
            Ok(preview.report.changed())
        })?;
        Ok(preview.report)
    }

    pub fn import_tsv(&self, path: &Path, domain: Option<&str>) -> Result<(), DictionaryError> {
        let batch = Batch::read(path, domain)?;
        self.update(true, |data| Ok(batch.merge(data).changed()))
    }
}
