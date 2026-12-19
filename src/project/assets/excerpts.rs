//! Local, opt-in derived evidence. No implicit extraction, provider call,
//! device transfer, or promotion of original bytes into project notes.
use super::*;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
pub(super) struct Excerpt {
    pub source: String,
    pub revision: String,
    pub selector: String,
    pub text: String,
    pub origin: String,
}
fn path(project: &Project) -> PathBuf {
    project.meta_dir().join("file-excerpts-v1.json")
}
pub(super) fn load(project: &Project) -> Result<Vec<Excerpt>> {
    let p = path(project);
    match p.symlink_metadata() {
        Ok(m) => {
            ensure!(m.is_file() && m.len() <= 4 * 1024 * 1024, "invalid local file evidence store");
            Ok(serde_json::from_slice(&fs::read(p)?)?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}
fn store(project: &Project, rows: &[Excerpt]) -> Result<()> {
    let bytes = serde_json::to_vec(rows)?;
    ensure!(bytes.len() <= 4 * 1024 * 1024, "local evidence quota reached; remove an excerpt first");
    files::write_private_atomic(&path(project), &bytes)
}
pub(crate) fn remember(project: &Project, reference: &str, selector: &str, manual: Option<&str>) -> Result<()> {
    ensure!(
        !selector.is_empty()
            && selector.len() <= 96
            && selector.bytes().all(|c| c.is_ascii_alphanumeric() || b"-=,:+._@".contains(&c)),
        "choose a page, line, image region or audio interval"
    );
    let asset = resolve(project, reference)?;
    let file = verified_path(project, &asset)?;
    let (text, origin) = match manual {
        Some(s) => {
            ensure!(
                !selector.starts_with("ocr") && !selector.starts_with("transcri"),
                "use the source region/time selector for a manual caption"
            );
            // Validate that the selected anchor exists; a manual caption never
            // triggers an OCR or transcription adapter.
            crate::docs::local::validate_anchor(&file, selector)?;
            (s.trim().to_string(), "manual")
        }
        None => {
            let p = crate::docs::local::inspect(&file, selector)?;
            ensure!(p.has_evidence(), "no source evidence was found at this selection; nothing saved");
            (p.text, "local adapter")
        }
    };
    ensure!(
        !text.is_empty()
            && text.len() <= 16384
            && !text.contains('\0')
            && crate::record::secrets::mask(&text).1.is_empty(),
        "excerpt empty, too large, or contains credentials"
    );
    let _guard = files::WriteLock::take(&project.meta_dir())?;
    let current = resolve(project, &asset.reference)?;
    ensure!(current.revision == asset.revision, "file changed while preparing excerpt; nothing saved");
    let mut rows = load(project)?;
    rows.retain(|e| {
        !(e.source == asset.reference && e.revision == asset.revision && e.selector == selector && e.origin == origin)
    });
    ensure!(rows.len() < 1024, "local excerpt limit reached");
    rows.push(Excerpt {
        source: asset.reference,
        revision: asset.revision,
        selector: selector.into(),
        text,
        origin: origin.into(),
    });
    store(project, &rows)
}
pub(crate) fn forget(project: &Project, reference: &str) -> Result<()> {
    let _guard = files::WriteLock::take(&project.meta_dir())?;
    let a = resolve(project, reference)?;
    let mut rows = load(project)?;
    rows.retain(|e| e.source != a.reference);
    store(project, &rows)
}
