// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::io::Read;
use std::path::Path;

use anki::collection::CollectionBuilder;
use anki::services::DecksService;
use anki::services::NotetypesService;
use anki::services::SearchService;
use anki_proto::decks::DeckTreeNode;
use anki_proto::decks::DeckTreeRequest;
use anki_proto::import_export::package_metadata::Version;
use anki_proto::import_export::MediaEntries;
use anki_proto::import_export::PackageMetadata;
use anki_proto::notetypes::notetype::config::Kind as NotetypeKind;
use anki_proto::notetypes::NotetypeId;
use anki_proto::search::SearchRequest;
use anyhow::bail;
use anyhow::Context;
use anyhow::Result;
use prost::Message;
use serde::Deserialize;
use serde::Serialize;
use zip::result::ZipError;
use zip::ZipArchive;

const MAX_SAMPLE_MEDIA_NAMES: usize = 20;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApkgPackageVersion {
    Latest,
    Legacy2,
    Legacy1,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApkgDeckSummary {
    pub id: i64,
    pub name: String,
    pub card_count: u32,
    pub total_including_children: u32,
    pub filtered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApkgNotetypeSummary {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub field_names: Vec<String>,
    pub template_names: Vec<String>,
    pub note_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApkgInspection {
    pub package_version: ApkgPackageVersion,
    pub decks: Vec<ApkgDeckSummary>,
    pub notetypes: Vec<ApkgNotetypeSummary>,
    pub note_count: usize,
    pub card_count: usize,
    pub media_count: usize,
    pub media_total_bytes: u64,
    pub sample_media_names: Vec<String>,
    pub has_scheduling: bool,
}

struct CollectionInspection {
    decks: Vec<ApkgDeckSummary>,
    notetypes: Vec<ApkgNotetypeSummary>,
    note_count: usize,
    card_count: usize,
    has_scheduling: bool,
}

/// Inspect an `.apkg` package read-only without modifying any live collection.
pub fn inspect_apkg(path: &Path) -> Result<ApkgInspection> {
    let file =
        File::open(path).with_context(|| format!("failed to open apkg at '{}'", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("'{}' is not a valid zip/apkg archive", path.display()))?;

    let package_version = detect_package_version(&mut archive)?;
    let col_info = inspect_collection(&mut archive, package_version)?;
    let (media_count, media_total_bytes, sample_media_names) =
        inspect_media(&mut archive, package_version)?;

    Ok(ApkgInspection {
        package_version,
        decks: col_info.decks,
        notetypes: col_info.notetypes,
        note_count: col_info.note_count,
        card_count: col_info.card_count,
        media_count,
        media_total_bytes,
        sample_media_names,
        has_scheduling: col_info.has_scheduling,
    })
}

fn detect_package_version(archive: &mut ZipArchive<File>) -> Result<ApkgPackageVersion> {
    let meta_bytes = match archive.by_name("meta") {
        Ok(mut entry) => {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .context("failed to read 'meta' entry")?;
            Some(buf)
        }
        Err(ZipError::FileNotFound) => None,
        Err(err) => return Err(err).context("failed to inspect 'meta' entry"),
    };

    if let Some(bytes) = meta_bytes {
        let meta = PackageMetadata::decode(bytes.as_slice())
            .context("failed to decode protobuf package metadata")?;
        return match meta.version() {
            Version::Latest => Ok(ApkgPackageVersion::Latest),
            Version::Legacy2 => Ok(ApkgPackageVersion::Legacy2),
            Version::Legacy1 => Ok(ApkgPackageVersion::Legacy1),
            Version::Unknown => {
                bail!("apkg package version is unknown or requires a newer version of Anki")
            }
        };
    }

    if archive.by_name("collection.anki21").is_ok() {
        Ok(ApkgPackageVersion::Legacy2)
    } else if archive.by_name("collection.anki2").is_ok() {
        Ok(ApkgPackageVersion::Legacy1)
    } else {
        bail!("archive does not contain a valid Anki collection database")
    }
}

fn collection_entry_name(version: ApkgPackageVersion) -> &'static str {
    match version {
        ApkgPackageVersion::Latest => "collection.anki21b",
        ApkgPackageVersion::Legacy2 => "collection.anki21",
        ApkgPackageVersion::Legacy1 => "collection.anki2",
    }
}

fn inspect_collection(
    archive: &mut ZipArchive<File>,
    version: ApkgPackageVersion,
) -> Result<CollectionInspection> {
    let tmpdir = tempfile::tempdir().context("failed to create temp directory for inspection")?;
    let db_path = tmpdir.path().join("collection.anki2");

    let entry_name = collection_entry_name(version);
    {
        let mut zip_entry = archive
            .by_name(entry_name)
            .with_context(|| format!("missing '{entry_name}' in apkg archive"))?;
        let mut out_file =
            File::create(&db_path).context("failed to create temporary sqlite file")?;
        if version == ApkgPackageVersion::Latest {
            zstd::stream::copy_decode(&mut zip_entry, &mut out_file)
                .context("failed to zstd-decompress collection.anki21b")?;
        } else {
            io::copy(&mut zip_entry, &mut out_file)
                .context("failed to extract legacy sqlite collection")?;
        }
    }

    let mut col = CollectionBuilder::new(&db_path)
        .build()
        .context("failed to open extracted collection for inspection")?;

    let tree = DecksService::deck_tree(&mut col, DeckTreeRequest { now: 0 })
        .context("failed to load deck tree from apkg collection")?;
    let mut decks = Vec::new();
    collect_deck_summaries(&tree, "", &mut decks);

    let nt_counts = NotetypesService::get_notetype_names_and_counts(&mut col)
        .context("failed to load notetypes from apkg collection")?;
    let mut notetypes = Vec::with_capacity(nt_counts.entries.len());
    for entry in nt_counts.entries {
        let nt = NotetypesService::get_notetype(&mut col, NotetypeId { ntid: entry.id })
            .with_context(|| format!("failed to load notetype {}", entry.id))?;
        let kind = match nt.config.as_ref().map(|c| c.kind()) {
            Some(NotetypeKind::Cloze) => "cloze",
            _ => "normal",
        }
        .to_string();
        let field_names = nt.fields.into_iter().map(|f| f.name).collect();
        let template_names = nt.templates.into_iter().map(|t| t.name).collect();
        notetypes.push(ApkgNotetypeSummary {
            id: entry.id,
            name: entry.name,
            kind,
            field_names,
            template_names,
            note_count: entry.use_count,
        });
    }

    let note_count = SearchService::search_notes(
        &mut col,
        SearchRequest {
            search: String::new(),
            order: None,
        },
    )
    .context("failed to count notes in apkg collection")?
    .ids
    .len();

    let card_count = SearchService::search_cards(
        &mut col,
        SearchRequest {
            search: String::new(),
            order: None,
        },
    )
    .context("failed to count cards in apkg collection")?
    .ids
    .len();

    let has_scheduling = !SearchService::search_cards(
        &mut col,
        SearchRequest {
            search: "-is:new".to_string(),
            order: None,
        },
    )
    .context("failed to check scheduling state in apkg collection")?
    .ids
    .is_empty();

    col.close(None)
        .context("failed to close temporary inspection collection")?;

    Ok(CollectionInspection {
        decks,
        notetypes,
        note_count,
        card_count,
        has_scheduling,
    })
}

fn collect_deck_summaries(
    node: &DeckTreeNode,
    parent_prefix: &str,
    out: &mut Vec<ApkgDeckSummary>,
) {
    let full_name = if node.deck_id == 0 {
        String::new()
    } else if parent_prefix.is_empty() {
        node.name.clone()
    } else {
        format!("{parent_prefix}::{}", node.name)
    };

    if node.deck_id != 0 {
        out.push(ApkgDeckSummary {
            id: node.deck_id,
            name: full_name.clone(),
            card_count: node.total_in_deck,
            total_including_children: node.total_including_children,
            filtered: node.filtered,
        });
    }

    for child in &node.children {
        collect_deck_summaries(child, &full_name, out);
    }
}

fn inspect_media(
    archive: &mut ZipArchive<File>,
    version: ApkgPackageVersion,
) -> Result<(usize, u64, Vec<String>)> {
    let raw_media = match archive.by_name("media") {
        Ok(mut entry) => {
            let mut buf = Vec::new();
            if version == ApkgPackageVersion::Latest {
                zstd::stream::copy_decode(&mut entry, &mut buf)
                    .context("failed to decompress zstd media manifest")?;
            } else {
                entry
                    .read_to_end(&mut buf)
                    .context("failed to read legacy media manifest")?;
            }
            Some(buf)
        }
        Err(ZipError::FileNotFound) => None,
        Err(err) => return Err(err).context("failed to read 'media' manifest"),
    };

    let Some(bytes) = raw_media else {
        return Ok((0, 0, Vec::new()));
    };

    if version == ApkgPackageVersion::Latest {
        let manifest = MediaEntries::decode(bytes.as_slice())
            .context("failed to decode protobuf MediaEntries")?;
        let media_count = manifest.entries.len();
        let media_total_bytes = manifest.entries.iter().map(|e| u64::from(e.size)).sum();
        let sample_media_names = manifest
            .entries
            .into_iter()
            .take(MAX_SAMPLE_MEDIA_NAMES)
            .map(|e| e.name)
            .collect();
        Ok((media_count, media_total_bytes, sample_media_names))
    } else {
        if bytes.is_empty() {
            return Ok((0, 0, Vec::new()));
        }
        let map: HashMap<String, String> =
            serde_json::from_slice(&bytes).context("failed to parse legacy JSON media manifest")?;
        let mut entries: Vec<(String, String)> = map.into_iter().collect();
        entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let media_count = entries.len();
        let mut media_total_bytes: u64 = 0;
        for (zip_key, _) in &entries {
            if let Ok(file) = archive.by_name(zip_key) {
                media_total_bytes = media_total_bytes.saturating_add(file.size());
            }
        }
        let sample_media_names = entries
            .into_iter()
            .take(MAX_SAMPLE_MEDIA_NAMES)
            .map(|(_, filename)| filename)
            .collect();
        Ok((media_count, media_total_bytes, sample_media_names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_package_version_for_swift_codable() {
        assert_eq!(
            serde_json::to_string(&ApkgPackageVersion::Latest).unwrap(),
            "\"latest\""
        );
        assert_eq!(
            serde_json::to_string(&ApkgPackageVersion::Legacy2).unwrap(),
            "\"legacy2\""
        );
        assert_eq!(
            serde_json::to_string(&ApkgPackageVersion::Legacy1).unwrap(),
            "\"legacy1\""
        );
    }
}
