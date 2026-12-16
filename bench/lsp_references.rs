//! Offline experiment (#189), not a language-server client. Compare direct
//! caller spans in the shopkit fixture to a saved textDocument/references
//! result for pricing.WithTax (exclude the declaration). For an actual export:
//! PG_LSP_REFERENCES=path.json cargo test compare_references -- --nocapture
//! Without that variable the test validates the comparison against two
//! hand-annotated call sites, NOT a measurement of any language server.
use super::*;
use crate::project::Home;
use crate::state::links::Links;
use anyhow::Context;
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn compare_references() -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/fixture/shopkit");
    let temp = tempfile::tempdir()?;
    let home = Home { root: temp.path().to_owned() };
    let project = home.create_project("shopkit")?;
    Links::link(&home, &source, &project.name)?;
    let (code, _) = CodeIndex::open(&home, &project)?.context("fixture missing")?;
    let target = code.named("WithTax")?.into_iter().find(|s| s.path == "pricing/tax.go").context("no WithTax")?;
    let callers = of_symbol(&code, &target)?.callers;
    let export = std::env::var_os("PG_LSP_REFERENCES");
    let data: Value = match &export {
        Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
        None => json!([
            {"uri":"file:///shopkit/cart/cart.go","range":{"start":{"line":28}}},
            {"uri":"file:///shopkit/pricing/tax_test.go","range":{"start":{"line":7}}}
        ]),
    };
    let refs = data.get("result").unwrap_or(&data).as_array().context("expected a Location[]")?;
    let mut hits = std::collections::HashSet::new();
    let mut unmatched = 0;
    for loc in refs {
        // Compare the export only; do not open URIs supplied by a server.
        let uri = loc["uri"].as_str().context("missing URI")?;
        let line = loc["range"]["start"]["line"].as_u64().context("missing zero-based line")?.saturating_add(1);
        let mut found = false;
        for (i, c) in callers.iter().enumerate() {
            if uri.ends_with(&format!("/{}", c.sym.path)) && (c.sym.start as u64..=c.sym.end as u64).contains(&line) {
                hits.insert(i);
                found = true;
            }
        }
        if !found {
            unmatched += 1;
        }
    }
    println!(
        "{}: {} of {} caller spans overlap; {} of {} locations unmatched",
        if export.is_some() { "export" } else { "hand annotated" },
        hits.len(),
        callers.len(),
        unmatched,
        refs.len()
    );
    if export.is_none() {
        assert_eq!((hits.len(), callers.len(), unmatched), (2, 2, 0));
    }
    Ok(())
}
