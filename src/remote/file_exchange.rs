//! One explicitly selected project asset, one representation. This is not
//! a path API: a note grant, file name, or MCP caller cannot authorize an
//! upload, resolve a workstation path or read another representation.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};

pub(crate) const CHUNK_SIZE: usize = 48 * 1024;
pub(crate) const ORIGINAL_LIMIT: usize = 4 * 1024 * 1024;
const TEXT_LIMIT: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub(crate) enum View {
    Metadata,
    Extraction,
    Original,
}
impl View {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Extraction => "extraction",
            Self::Original => "original",
        }
    }
    pub(crate) fn root(self) -> &'static str {
        match self {
            Self::Metadata => "paragma/files-v1/metadata",
            Self::Extraction => "paragma/files-v1/extraction",
            Self::Original => "paragma/files-v1/original",
        }
    }
}

#[derive(Default, Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Grant {
    /// No wildcards. Read and publish both require this exact file reference.
    references: Vec<String>,
    metadata: bool,
    extraction: bool,
    original: bool,
    pub(super) publish: bool,
}
impl Grant {
    pub(crate) fn local(views: &[View], references: Vec<String>) -> Result<Self> {
        let grant = Self {
            references,
            metadata: views.contains(&View::Metadata),
            extraction: views.contains(&View::Extraction),
            original: views.contains(&View::Original),
            publish: false,
        };
        grant.validate(true, true, false, false)?;
        Ok(grant)
    }
    pub(crate) fn active(&self) -> bool {
        self.metadata || self.extraction || self.original
    }
    pub(super) fn validate(&self, project: bool, read: bool, write: bool, replicate: bool) -> Result<()> {
        ensure!(self.references.len() <= 128 && self.references.iter().all(|r| key(r).is_ok()), "invalid file grants");
        ensure!(
            self.references.iter().collect::<std::collections::BTreeSet<_>>().len() == self.references.len(),
            "duplicate file grant"
        );
        ensure!(self.active() != self.references.is_empty(), "file grants require explicit references and views");
        ensure!(!self.active() || project && read, "file grants require a readable Project binding");
        ensure!(
            !self.publish || self.active() && replicate && write,
            "only an enrolled writable device may publish files"
        );
        Ok(())
    }
    pub(crate) fn allows(&self, reference: &str, view: View) -> bool {
        self.references.iter().any(|r| r == reference) && self.views().contains(&view)
    }
    pub(crate) fn catalog(&self) -> Value {
        json!({"scope":"project","granted_references":self.references,"read":self.views(),"published_status":"use pg_file_read to check"})
    }
    pub(crate) fn views(&self) -> Vec<View> {
        [(self.metadata, View::Metadata), (self.extraction, View::Extraction), (self.original, View::Original)]
            .into_iter()
            .filter_map(|(on, v)| on.then_some(v))
            .collect()
    }
}

/// The provider key is generated, not accepted as caller-supplied input.
pub(crate) fn key(reference: &str) -> Result<String> {
    let (note, id) =
        reference.strip_prefix("file:").and_then(|r| r.split_once(':')).context("expected a managed file reference")?;
    ensure!(
        (1..=64).contains(&note.len())
            && note.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid managed file reference"
    );
    Ok(format!("{}.md", crate::project::files::digest(reference.as_bytes())))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Area {
    Project,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogSelection {
    #[serde(rename = "scope")]
    pub _scope: Area,
}

pub(crate) fn catalog_schema() -> Value {
    json!({"name":"pg_file_list","description":"List only explicitly granted Project file references and views, without opening any content.",
        "annotations":{"readOnlyHint":true,"openWorldHint":false},
        "inputSchema":{"type":"object","additionalProperties":false,"required":["scope"],"properties":{"scope":{"type":"string","enum":["project"]}}}})
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub scope: Area,
    pub reference: String,
    pub representation: View,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}
fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl Selection {
    pub(super) fn key(&self) -> Result<String> {
        let base = key(&self.reference)?;
        let Some(part) = self.part.as_deref() else { return Ok(base) };
        match self.representation {
            View::Metadata => anyhow::bail!("metadata has no part selector"),
            View::Original => {
                self.chunk()?.context("invalid original part")?;
            }
            View::Extraction => {
                ensure!(
                    (1..=64).contains(&part.len())
                        && part.bytes().all(|c| c.is_ascii_alphanumeric()
                            || matches!(c, b'-' | b':' | b'+' | b'_' | b',' | b'.' | b'=' | b'@')),
                    "invalid extraction selector"
                )
            }
        }
        Ok(format!(
            "{}.md",
            crate::project::files::digest(format!("{base}:{}:{part}", self.representation.name()).as_bytes())
        ))
    }
    pub(super) fn chunk(&self) -> Result<Option<(usize, &str)>> {
        if self.representation != View::Original {
            return Ok(None);
        }
        let Some(part) = self.part.as_deref() else { return Ok(None) };
        let (s, version) =
            part.strip_prefix("chunk:").and_then(|v| v.split_once(':')).context("expected chunk:<index>:<sha256>")?;
        let n = s.parse::<usize>()?;
        ensure!(
            is_sha256(version) && n < ORIGINAL_LIMIT.div_ceil(CHUNK_SIZE) && s == n.to_string(),
            "invalid original edition or chunk index"
        );
        Ok(Some((n, version)))
    }
    pub(super) fn for_chunk(&self, index: usize, edition: &str) -> Self {
        Self { part: Some(format!("chunk:{index}:{edition}")), ..self.clone() }
    }
    pub(super) fn full(&self) -> Self {
        Self { part: None, ..self.clone() }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "representation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Projection {
    Metadata { name: String, title: String, description: String, tags: Vec<String> },
    Extraction { part: Option<String>, kind: String, text: String },
    Original { size: usize, sha256: String, base64: String },
    OriginalManifest { size: usize, sha256: String, chunk_bytes: usize, chunk_hashes: Vec<String> },
}
fn bounded(s: &str, limit: usize, multiline: bool) -> bool {
    s.len() <= limit
        && s.chars().all(|c| {
            (!c.is_control() || multiline && matches!(c, '\n' | '\r' | '\t'))
                && !matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}
impl Projection {
    pub(super) fn validate(&self, select: &Selection) -> Result<()> {
        select.key()?;
        match (select.representation, self) {
            (View::Metadata, Self::Metadata { name, title, description, tags }) => {
                ensure!(
                    !name.is_empty()
                        && !name.contains(['/', '\\'])
                        && bounded(name, 255, false)
                        && bounded(title, 512, false)
                        && bounded(description, 2048, true)
                        && tags.len() <= 32
                        && tags.iter().all(|t| bounded(t, 96, false)),
                    "invalid file metadata"
                );
            }
            (View::Extraction, Self::Extraction { part, kind, text }) => {
                ensure!(
                    part == &select.part && bounded(kind, 96, false) && bounded(text, TEXT_LIMIT, true),
                    "invalid or unavailable extraction part"
                );
            }
            (View::Original, Self::OriginalManifest { size, sha256, chunk_bytes, chunk_hashes }) => {
                ensure!(
                    select.part.is_none()
                        && (CHUNK_SIZE + 1..=ORIGINAL_LIMIT).contains(size)
                        && *chunk_bytes == CHUNK_SIZE
                        && chunk_hashes.len() == size.div_ceil(CHUNK_SIZE)
                        && is_sha256(sha256)
                        && chunk_hashes.iter().all(|v| is_sha256(v)),
                    "invalid original manifest"
                );
            }
            (View::Original, Self::Original { size, sha256, base64 }) => {
                ensure!(
                    *size <= CHUNK_SIZE && base64.len() <= CHUNK_SIZE.div_ceil(3) * 4,
                    "original exceeds the size limit"
                );
                let bytes = STANDARD.decode(base64)?;
                ensure!(
                    bytes.len() == *size && crate::project::files::digest(&bytes) == *sha256,
                    "original is incomplete"
                );
                // Check decoded data, not only its transport encoding.
                ensure!(
                    crate::record::secrets::mask(&String::from_utf8_lossy(&bytes)).1.is_empty(),
                    "original contains a recognizable credential"
                );
            }
            _ => anyhow::bail!("unexpected file representation"),
        }
        ensure!(
            crate::record::secrets::mask(&serde_json::to_string(self)?).1.is_empty(),
            "file representation contains a recognizable credential"
        );
        Ok(())
    }
}

pub(crate) fn from_local(project: &crate::project::Project, select: &Selection) -> Result<Projection> {
    select.key()?;
    let asset = crate::project::assets::resolve_registered(project, &select.reference)?;
    let projection = match select.representation {
        View::Metadata => Projection::Metadata {
            name: asset.name,
            title: asset.title,
            description: asset.description,
            tags: asset.tags,
        },
        View::Extraction => {
            // Extract only from the exact bytes of the owner's registered
            // edition. The path is not reopened after its revision check.
            let bytes = selected_bytes(project, &asset, 24 * 1024 * 1024)?;
            let suffix = std::path::Path::new(&asset.name).extension().and_then(|s| s.to_str()).unwrap_or("");
            ensure!(
                suffix.len() <= 32 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()),
                "unsupported file extension for extraction"
            );
            let mut copy = tempfile::Builder::new().suffix(&format!(".{suffix}")).tempfile()?;
            copy.write_all(&bytes)?;
            let preview = crate::docs::local::inspect(copy.path(), select.part.as_deref().unwrap_or(""))?;
            ensure!(preview.has_evidence(), "no extractable evidence for the requested part");
            Projection::Extraction { part: select.part.clone(), kind: preview.kind.to_string(), text: preview.text }
        }
        View::Original => {
            let bytes = original_bytes(project, &asset)?;
            if let Some((index, edition)) = select.chunk()? {
                let sha = crate::project::files::digest(&bytes);
                ensure!(bytes.len() > CHUNK_SIZE && sha == edition, "this original edition is no longer current");
                raw_projection(bytes.chunks(CHUNK_SIZE).nth(index).context("chunk outside original")?)
            } else {
                original_header(&bytes)
            }
        }
    };
    projection.validate(select)?;
    Ok(projection)
}

fn selected_bytes(
    project: &crate::project::Project,
    asset: &crate::project::assets::Asset,
    limit: usize,
) -> Result<Vec<u8>> {
    let path = crate::project::assets::checked_relative(&project.dir, &asset.rel)?;
    let (file, metadata) = crate::docs::local::open_regular(&path)?;
    ensure!(metadata.len() <= limit as u64, "file exceeds the transfer or extraction limit");
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == metadata.len() && crate::project::attach::hash(&bytes) == asset.revision,
        "original differs from its registered edition; inspect the owner note before sharing"
    );
    Ok(bytes)
}
fn original_bytes(project: &crate::project::Project, asset: &crate::project::assets::Asset) -> Result<Vec<u8>> {
    let bytes = selected_bytes(project, asset, ORIGINAL_LIMIT)?;
    check_original(&bytes)?;
    Ok(bytes)
}

pub(super) fn check_original(bytes: &[u8]) -> Result<()> {
    ensure!(
        crate::record::secrets::mask(&String::from_utf8_lossy(bytes)).1.is_empty(),
        "original contains a recognizable credential"
    );
    Ok(())
}

fn raw_projection(bytes: &[u8]) -> Projection {
    Projection::Original {
        size: bytes.len(),
        sha256: crate::project::files::digest(bytes),
        base64: STANDARD.encode(bytes),
    }
}
fn original_header(bytes: &[u8]) -> Projection {
    if bytes.len() <= CHUNK_SIZE {
        return raw_projection(bytes);
    }
    Projection::OriginalManifest {
        size: bytes.len(),
        sha256: crate::project::files::digest(bytes),
        chunk_bytes: CHUNK_SIZE,
        chunk_hashes: bytes.chunks(CHUNK_SIZE).map(crate::project::files::digest).collect(),
    }
}

/// Plan one explicit publication from one checked edition. No scope or path is guessed.
pub(super) type Publication = (Projection, Vec<(Selection, Projection)>);
pub(super) fn plan(project: &crate::project::Project, selection: &Selection) -> Result<Publication> {
    if selection.representation != View::Original {
        return Ok((from_local(project, selection)?, vec![]));
    }
    ensure!(
        selection.part.is_none(),
        "share the complete original; interrupted transfers resume automatically on retry"
    );
    let bytes = original_bytes(project, &crate::project::assets::resolve_registered(project, &selection.reference)?)?;
    let header = original_header(&bytes);
    header.validate(selection)?;
    let chunks = if let Projection::OriginalManifest { sha256, .. } = &header {
        bytes.chunks(CHUNK_SIZE).enumerate().map(|(i, b)| (selection.for_chunk(i, sha256), raw_projection(b))).collect()
    } else {
        vec![]
    };
    Ok((header, chunks))
}

/// Only a complete manifest unlocks chunk reads. Staged pieces are never
/// exposed through the note cursor, a different file, or an earlier edition.
pub(super) fn matched_chunk(manifest: &Projection, selection: &Selection, chunk: &Projection) -> Result<Vec<u8>> {
    let Projection::OriginalManifest { size, sha256, chunk_hashes, .. } = manifest else {
        anyhow::bail!("not a chunked edition")
    };
    let (index, edition) = selection.chunk()?.context("expected chunk selector")?;
    let Projection::Original { size: length, sha256: hash, base64 } = chunk else {
        anyhow::bail!("invalid chunk record")
    };
    ensure!(
        edition == sha256
            && chunk_hashes.get(index) == Some(hash)
            && *length == (size.saturating_sub(index * CHUNK_SIZE)).min(CHUNK_SIZE),
        "chunk does not belong to this complete original"
    );
    chunk.validate(selection)?;
    Ok(STANDARD.decode(base64)?)
}

pub(crate) fn selection_schema(views: &[View]) -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scope","reference","representation"],
        "properties":{"scope":{"type":"string","enum":["project"]},
        "reference":{"type":"string","description":"Exact managed file reference. Not a filesystem path."},
        "representation":{"type":"string","enum":views},
        "part":{"type":"string","description":"Bounded extraction selector, or chunk:<zero-based-index>:<published-sha256> for a chunked original; never a command."}}})
}

pub(crate) fn capabilities(views: &[View], remote: bool) -> Value {
    json!({"version":1,"transport":if remote{"remote"}else{"stdio"},"scopes":["project"],"read":views,
        "max_original_bytes":ORIGINAL_LIMIT,"inline_and_chunk_bytes":CHUNK_SIZE,"max_extraction_bytes":TEXT_LIMIT,"arbitrary_paths":false,
        "automatic_file_transfer":false,"read_source":if remote{"explicit_device_publication"}else{"selected_local_project"},
        "user_files":false})
}
