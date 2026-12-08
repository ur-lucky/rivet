use crate::{
    config::{BackendKind, Project},
    state::{Store, hash},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, path::Path};

pub fn run(from: &Path, to: &Path, env: &str, history_only: bool) -> Result<()> {
    let src = Project::load(Some(from), env)?;
    let dst = Project::load(Some(to), env)?;
    ensure!(
        src.universe() == dst.universe(),
        "source and destination universes differ"
    );
    let mut source = Store::open(&src)?;
    ensure!(
        source.get("state.json")?.is_some(),
        "source has no saved state"
    );
    ensure!(
        source.data.active.is_none()
            && source.data.pending_creates.is_empty()
            && !source.data.media.values().any(|v| v["submitting"] == true),
        "resolve unfinished operations before migrating"
    );
    let destination = Store::open(&dst)?;
    let mut digests = BTreeSet::new();
    for release in &mut source.data.releases {
        if release.legacy_archive {
            for artifact in release.artifacts.values() {
                digests.insert(artifact.sha256.clone());
            }
            if history_only {
                release.legacy_archive = false;
            }
        }
    }
    ensure!(
        history_only || dst.state.kind() != BackendKind::Gist || digests.is_empty(),
        "{} archived builds cannot be stored in a Gist; pass --history-only to preserve them only at the source",
        digests.len()
    );
    let record = serde_json::to_vec_pretty(&source.data)?;
    if destination.get("state.json")?.is_some() {
        ensure!(
            serde_json::to_value(&destination.data)? == serde_json::to_value(&source.data)?,
            "destination already contains different state"
        );
    }
    if !history_only {
        for digest in &digests {
            ensure!(
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid archive digest"
            );
            let key = format!("objects/{digest}");
            let bytes = source.get(&key)?.context("missing source archive")?;
            ensure!(hash(&bytes) == *digest, "source archive digest mismatch");
            destination.put(&key, bytes)?;
            ensure!(
                destination.get(&key)?.is_some_and(|b| hash(&b) == *digest),
                "destination archive verification failed"
            );
        }
    }
    destination.put("state.json", record.clone())?;
    ensure!(
        destination.get("state.json")? == Some(record),
        "destination state verification failed"
    );
    println!(
        "verified migration for universe {} ({} releases)",
        src.universe(),
        source.data.releases.len()
    );
    Ok(())
}
