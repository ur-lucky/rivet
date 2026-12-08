use crate::{
    cloud::Cloud,
    config::{Map, Project, id},
    state::{Artifact, PriorVersion, atomic, hash},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path};

pub type Baseline = Map<Option<PriorVersion>>;

pub struct PublishedHistory {
    pub current: Option<u64>,
    pub versions: BTreeSet<u64>,
}

pub fn published(cloud: &Cloud, place: &str) -> Result<Option<String>> {
    Ok(published_history(cloud, place)?
        .current
        .map(|v| v.to_string()))
}

pub fn published_history(cloud: &Cloud, place: &str) -> Result<PublishedHistory> {
    let mut cursor = String::new();
    let mut seen = BTreeSet::new();
    let mut versions = BTreeSet::new();
    let mut current = None;
    let mut has_publish_status = false;
    loop {
        let mut args = vec![("isPublished", "true"), ("pageSize", "50")];
        if !cursor.is_empty() {
            args.push(("cursor", &cursor));
        }
        let page = cloud
            .place_history(place, &args)
            .with_context(|| format!("reading published history for place {place}"))?;
        for row in page["placeVersions"]
            .as_array()
            .context("ambiguous place history: missing versions")?
        {
            let published = row["isPublished"]
                .as_bool()
                .context("history entry lacks publication status")?;
            if published {
                let version = id(&row["version"])?.parse::<u64>()?;
                versions.insert(version);
                if !row["publishStatus"].is_null() {
                    has_publish_status = true;
                    // Roblox marks the live publication as 1 and superseded publications as 2.
                    match row["publishStatus"].as_u64() {
                        Some(1) => {
                            ensure!(
                                current.is_none_or(|v| v == version),
                                "ambiguous live versions for place {place}"
                            );
                            current = Some(version);
                        }
                        Some(2) => {}
                        _ => bail!("unknown publish status for place {place} version {version}"),
                    }
                }
            }
        }
        let next = page["nextCursor"].as_str().unwrap_or("");
        match page["hasMore"].as_bool() {
            Some(false) => break,
            Some(true) if !next.is_empty() && seen.insert(next.to_owned()) => {
                cursor = next.to_owned()
            }
            _ => bail!("ambiguous pagination in place {place} history"),
        }
    }
    if !has_publish_status && versions.len() == 1 {
        current = versions.first().copied();
    }
    ensure!(
        versions.is_empty() || current.is_some(),
        "no current version identified in published history for place {place}"
    );
    Ok(PublishedHistory { current, versions })
}

pub fn download(cloud: &Cloud, place: &str, version: &str) -> Result<(Vec<u8>, &'static str)> {
    ensure!(
        version
            .parse::<u64>()
            .is_ok_and(|v| v > 0 && v.to_string() == version),
        "invalid recorded version"
    );
    let bytes = cloud.place_bytes(place, version)?;
    let text = bytes
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(&bytes)
        .trim_ascii_start();
    let extension = if bytes.starts_with(b"<roblox!") {
        "rbxl"
    } else if text.starts_with(b"<roblox")
        || (text.starts_with(b"<?xml") && text.windows(7).any(|w| w == b"<roblox"))
    {
        "rbxlx"
    } else {
        bail!("invalid place content for {place} version {version}");
    };
    Ok((bytes, extension))
}

// Build a complete local backup before allowing any upload. On a fresh runner,
// reconstruct the same manifest from the checkpointed version numbers.
pub fn capture(
    p: &Project,
    cloud: &Cloud,
    release: &str,
    targets: &Map<Artifact>,
    versions: &Map<Option<String>>,
    saved: Option<&Baseline>,
) -> Result<Baseline> {
    ensure!(
        crate::config::safe_key(release),
        "invalid backup release ID"
    );
    let dir = p.path(&p.backup.directory).join(p.universe()).join(release);
    let mut before = Baseline::new();
    for (key, target) in targets {
        let place = &target.place_id;
        let version = versions.get(key).context("missing baseline for target")?;
        let prior = if let Some(version) = version {
            let previous = saved.and_then(|m| m.get(key)).and_then(Option::as_ref);
            if let Some(prev) = previous {
                ensure!(
                    &prev.version == version,
                    "inconsistent backup version for {key}"
                );
                ensure!(
                    Path::new(&prev.file).file_name().and_then(|f| f.to_str())
                        == Some(prev.file.as_str()),
                    "invalid backup filename"
                );
                if let Ok(existing) = fs::read(dir.join(&prev.file))
                    && hash(&existing) == prev.sha256
                {
                    before.insert(key.clone(), Some(prev.clone()));
                    continue;
                }
            }
            let (bytes, ext) = download(cloud, place, version)?;
            let digest = hash(&bytes);
            ensure!(
                previous.is_none_or(|old| old.sha256 == digest),
                "downloaded backup digest changed for {key} version {version}"
            );
            let file = format!("{key}-{place}-v{version}.{ext}");
            atomic(&dir.join(&file), &bytes)?;
            Some(PriorVersion {
                version: version.clone(),
                sha256: digest,
                file,
            })
        } else {
            None
        };
        before.insert(key.clone(), prior);
    }
    let manifest: Map<_> = targets
        .iter()
        .map(|(key, t)| {
            (
                key.clone(),
                json!({"placeId":t.place_id,"previous":before[key]}),
            )
        })
        .collect();
    atomic(
        &dir.join("manifest.json"),
        &serde_json::to_vec_pretty(
            &json!({"release":release,"universeId":p.universe(),"places":manifest}),
        )?,
    )?;
    println!("backup {}", dir.join("manifest.json").display());
    Ok(before)
}

pub fn recheck(cloud: &Cloud, key: &str, place: &str, before: &Map<Option<String>>) -> Result<u64> {
    let expected = before
        .get(key)
        .context("missing recorded predecessor")?
        .as_deref();
    let history = published_history(cloud, place)?;
    let live = history.current.map(|v| v.to_string());
    ensure!(
        live.as_deref() == expected,
        "place {key} changed since its published version was recorded (expected {expected:?}, found {live:?}); upload stopped. Run rivet recover to inspect the unfinished release"
    );
    Ok(history.versions.last().copied().unwrap_or(0))
}
