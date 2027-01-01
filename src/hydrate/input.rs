use super::{HResult, digest};
use crate::city::{CityClient, Document, DocumentQuery};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const CATALOG_MAX: usize = 512;
const JSON_MAX: usize = 8 * 1024 * 1024;
const PDF_MAX: usize = 8 * 1024 * 1024;
pub(super) const TEXT_MAX: usize = 128 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    pub city_time: String,
    pub approved_catalog: String,
    pub rules: Vec<Selection>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub id: String,
    pub verified_pdf_text: Option<String>,
    pub extraction: Option<String>,
}

pub(super) fn private_path(root: &Path, name: &str) -> HResult<PathBuf> {
    let path = Path::new(name);
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("invalid input path");
    }
    let full = root
        .join(path)
        .canonicalize()
        .map_err(|_| "input missing")?;
    if !full.starts_with(root) || !full.is_file() {
        return Err("invalid input path");
    }
    Ok(full)
}

pub(super) fn bytes(root: &Path, name: &str, max: usize) -> HResult<Vec<u8>> {
    let mut content = Vec::new();
    File::open(private_path(root, name)?)
        .map_err(|_| "cannot open input")?
        .take((max + 1) as u64)
        .read_to_end(&mut content)
        .map_err(|_| "cannot read input")?;
    if content.is_empty() || content.len() > max {
        return Err("input size invalid");
    }
    Ok(content)
}

pub(super) fn json<T: DeserializeOwned>(root: &Path, name: &str) -> HResult<T> {
    serde_json::from_slice(&bytes(root, name, JSON_MAX)?).map_err(|_| "invalid input JSON")
}

pub(super) fn write(root: &Path, name: &str, data: &[u8]) -> HResult<()> {
    let path = root.join(name);
    let tmp = path.with_extension("hydrate-tmp");
    if tmp.exists() {
        fs::remove_file(&tmp).map_err(|_| "cannot clear incomplete output")?;
    }
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|_| "cannot create output")?;
    file.write_all(data).map_err(|_| "cannot write output")?;
    file.sync_all().map_err(|_| "cannot sync output")?;
    drop(file);
    fs::rename(tmp, path).map_err(|_| "cannot publish output")
}

pub(super) fn pdf_name(index: usize) -> String {
    format!("pdf/{index}.pdf")
}

pub(super) fn pdf(root: &Path, index: usize) -> HResult<Vec<u8>> {
    let raw = bytes(root, &pdf_name(index), PDF_MAX)?;
    if !raw.starts_with(b"%PDF-") {
        return Err("invalid PDF source");
    }
    Ok(raw)
}

fn check_catalog(docs: &[Document]) -> HResult<()> {
    if docs.is_empty() || docs.len() > CATALOG_MAX {
        return Err("invalid catalog size");
    }
    let mut ids = HashSet::new();
    for doc in docs {
        let dates = chrono::NaiveDate::parse_from_str(&doc.issued, "%Y-%m-%d").and_then(|issued| {
            chrono::NaiveDate::parse_from_str(&doc.effective, "%Y-%m-%d")
                .map(|effective| issued <= effective)
        });
        let text = doc
            .body
            .as_ref()
            .is_some_and(|body| !body.trim().is_empty());
        let valid_pdf = doc.attachment.as_ref().is_some_and(|a| {
            a.id == doc.id && a.content_type.eq_ignore_ascii_case("application/pdf")
        });
        if doc.id.trim().is_empty()
            || doc.title.trim().is_empty()
            || doc.issuer.trim().is_empty()
            || !ids.insert(&doc.id)
            || !matches!(dates, Ok(true))
            || !(text && doc.attachment.is_none() || doc.body.is_none() && valid_pdf)
        {
            return Err("inconsistent catalog");
        }
    }
    Ok(())
}

pub(super) async fn snapshot(city: &CityClient, root: Option<&Path>) -> HResult<(usize, String)> {
    let mut docs = Vec::new();
    let mut total = None;
    loop {
        let offset = docs.len() as u64;
        let page = city
            .documents(&DocumentQuery {
                limit: Some(50),
                offset: Some(offset),
                ..Default::default()
            })
            .await
            .map_err(|_| "cannot fetch catalog")?;
        let end = offset + page.documents.len() as u64;
        if page.offset != offset
            || page.total > CATALOG_MAX as u64
            || total.is_some_and(|previous| previous != page.total)
            || page.documents.is_empty()
            || page.documents.len() > 50
            || end > page.total
            || (end < page.total) != page.next.is_some()
        {
            return Err("inconsistent catalog pagination");
        }
        total = Some(page.total);
        docs.extend(page.documents);
        if end == page.total {
            break;
        }
    }
    check_catalog(&docs)?;
    if let Some(root) = root {
        let pdf_dir = root.join("pdf");
        fs::create_dir_all(&pdf_dir).map_err(|_| "cannot create PDF directory")?;
        if pdf_dir
            .canonicalize()
            .map_err(|_| "invalid PDF directory")?
            != pdf_dir
        {
            return Err("invalid PDF directory");
        }
    }
    let mut fingerprints = vec![None; docs.len()];
    for (index, doc) in docs
        .iter()
        .enumerate()
        .filter(|(_, doc)| doc.body.is_none())
    {
        let raw = city
            .document_file(&doc.id)
            .await
            .map_err(|_| "cannot fetch PDF")?;
        if !raw.starts_with(b"%PDF-") || raw.len() > PDF_MAX {
            return Err("invalid PDF source");
        }
        fingerprints[index] = Some(super::hash(&raw));
        if let Some(root) = root {
            write(root, &pdf_name(index), &raw)?;
        }
    }
    if let Some(root) = root {
        let data = serde_json::to_vec_pretty(&docs).map_err(|_| "cannot encode catalog")?;
        if data.len() > JSON_MAX {
            return Err("catalog too large");
        }
        write(root, "catalog.json", &data)?;
    }
    Ok((docs.len(), catalog_digest(&docs, &fingerprints)?))
}

pub(super) fn catalog(root: &Path) -> HResult<(Vec<Document>, Vec<Option<String>>, String)> {
    let docs: Vec<Document> = json(root, "catalog.json")?;
    check_catalog(&docs)?;
    let mut fingerprints = Vec::new();
    for (index, doc) in docs.iter().enumerate() {
        fingerprints.push(if doc.body.is_none() {
            Some(super::hash(&pdf(root, index)?))
        } else {
            None
        });
    }
    let hash = catalog_digest(&docs, &fingerprints)?;
    Ok((docs, fingerprints, hash))
}

fn catalog_digest(docs: &[Document], fingerprints: &[Option<String>]) -> HResult<String> {
    let mut entries = Vec::new();
    for (doc, fingerprint) in docs.iter().zip(fingerprints) {
        let mut identity = serde_json::to_value(doc).map_err(|_| "cannot encode catalog")?;
        if let Some(attachment) = identity["attachment"].as_object_mut() {
            attachment.remove("url");
        }
        entries.push((&doc.id, identity, fingerprint));
    }
    entries.sort_unstable_by(|left, right| left.0.cmp(right.0));
    digest(&entries)
}
