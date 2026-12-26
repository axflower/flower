//! List catalog entries without a direct reading in the same sources as build.rs.
//! This is a coverage audit, not a claim about the first page or host input.
use flower_dict::{default_tables, entries, vocabulary, ReadingKind};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut indexed = HashSet::new();
    for table in default_tables() {
        for entry in table.entries() {
            indexed.insert(entry?.text);
        }
    }
    eprintln!("default texts: {}", indexed.len());
    for supplement in [
        include_str!("../data/lexicon/english.tsv"),
        include_str!("../data/lexicon/kaomoji.tsv"),
        include_str!("../data/lexicon/mixed.tsv"),
        include_str!("../data/lexicon/practical_phrases.tsv"),
    ] {
        for entry in entries(supplement) {
            indexed.insert(entry?.text);
        }
    }
    eprintln!("all indexed texts: {}", indexed.len());
    let mut counts = BTreeMap::new();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for item in vocabulary() {
        let item = item?;
        if !indexed.contains(item.text) {
            let kind = match item.reading_kind {
                ReadingKind::Existing => "E",
                ReadingKind::Automatic => "A",
                ReadingKind::Literal => "L",
                ReadingKind::Unresolved => "U",
            };
            *counts.entry(kind).or_insert(0usize) += 1;
            writeln!(out, "{}\t{kind}", item.text)?;
        }
    }
    out.flush()?;
    eprintln!("catalog gaps by reading status: {counts:?}");
    Ok(())
}
