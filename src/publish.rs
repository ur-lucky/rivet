use crate::{
    backup,
    cloud::Cloud,
    config::{Map, Project, id},
    state::{Artifact, Invocation, Release, ReleaseCommand, Store, hash},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, blocking::multipart::Part};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub fn input_path(p: &Project, key: &str, file: Option<&Path>) -> Result<(PathBuf, String)> {
    let cfg = p.places.get(key).context("unknown place")?;
    let path = match file {
        Some(path) => path.to_owned(),
        None => p.path(
            cfg.file
                .as_deref()
                .with_context(|| format!("no file configured for {key}"))?,
        ),
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        matches!(ext.as_str(), "rbxl" | "rbxlx"),
        "expected an rbxl or rbxlx place"
    );
    Ok((path, ext))
}

fn input(p: &Project, key: &str, file: Option<&Path>) -> Result<(PathBuf, Artifact)> {
    let (path, ext) = input_path(p, key, file)?;
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(!bytes.is_empty(), "empty place file");
    Ok((
        path,
        Artifact {
            place_id: id(&p.places[key].place_id)?,
            extension: ext,
            sha256: hash(&bytes),
        },
    ))
}

fn restore(
    s: &Store,
    cloud: &Cloud,
    old: &Release,
    key: &str,
    before: bool,
    dir: &Path,
) -> Result<(PathBuf, Artifact)> {
    let target = &old.artifacts[key];
    let archived = if old.legacy_archive && !before {
        ensure!(
            target.sha256.len() == 64 && target.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid archive digest"
        );
        s.get(&format!("objects/{}", target.sha256))?
    } else {
        None
    };
    let (bytes, ext) = if let Some(bytes) = archived {
        ensure!(
            hash(&bytes) == target.sha256,
            "archive digest mismatch for {key}"
        );
        (bytes, target.extension.as_str())
    } else {
        let version = if before {
            old.predecessor(key).flatten().with_context(|| {
                format!("{key} has no recorded predecessor; select another target with --place")
            })?
        } else {
            old.versions
                .get(key)
                .context("release lacks a confirmed Roblox version")?
        };
        backup::download(cloud, &target.place_id, version)
            .with_context(|| format!("downloading {key} version {version}"))?
    };
    let digest = hash(&bytes);
    if before
        && let Some(prior) = old
            .before
            .as_ref()
            .and_then(|b| b.get(key))
            .and_then(Option::as_ref)
    {
        ensure!(
            prior.sha256 == digest,
            "previous-version download digest mismatch for {key}"
        );
    }
    let path = dir.join(key);
    fs::write(&path, bytes)?;
    Ok((
        path,
        Artifact {
            place_id: target.place_id.clone(),
            extension: ext.into(),
            sha256: digest,
        },
    ))
}

pub fn target_keys(
    p: &Project,
    place: Option<&str>,
    file: Option<&Path>,
    release: Option<&Release>,
) -> Result<Vec<String>> {
    let keys: Vec<String> = match (place, release) {
        (Some(key), _) => {
            ensure!(p.places.contains_key(key), "unknown target place {key}");
            vec![key.into()]
        }
        (None, Some(r)) if r.closed_early => r.versions.keys().cloned().collect(),
        (None, Some(r)) => r.artifacts.keys().cloned().collect(),
        (None, None) => p.places.keys().cloned().collect(),
    };
    ensure!(!keys.is_empty(), "release has no confirmed place versions");
    if let Some(r) = release.filter(|r| r.closed_early) {
        for key in &keys {
            ensure!(
                r.versions.contains_key(key),
                "release has no confirmed publication for {key}"
            );
        }
    }
    ensure!(
        file.is_none() || keys.len() == 1,
        "--file requires one target place"
    );
    Ok(keys)
}

pub enum Publication<'a> {
    Deploy,
    Publish,
    Rollback(&'a str, bool),
}

fn already_live(s: &Store, artifact: &Artifact, live: Option<&str>) -> bool {
    let Some(version) = live else {
        return false;
    };
    s.data.releases.iter().rev().any(|release| {
        release.versions.iter().any(|(key, v)| {
            v == version
                && release.artifacts.get(key).is_some_and(|old| {
                    old.place_id == artifact.place_id && old.sha256 == artifact.sha256
                })
        })
    })
}

pub fn plan(
    p: &Project,
    s: &Store,
    cloud: &Cloud,
    keys: &[String],
    file: Option<&Path>,
) -> Result<()> {
    if let Some(release) = &s.data.active {
        println!(
            "unfinished release {}; run rivet recover for its saved targets",
            release.id
        );
        return Ok(());
    }
    for key in keys {
        if file.is_none() && p.places[key].file.is_none() {
            println!("place {key}: no configured build; supply --file for a single target");
            continue;
        }
        let (path, _) = input_path(p, key, file)?;
        if !path.try_exists()? {
            println!("place {key}: awaiting external build {}", path.display());
            continue;
        }
        let (_, artifact) = input(p, key, file)?;
        let live = backup::published(cloud, &artifact.place_id)?;
        if already_live(s, &artifact, live.as_deref()) {
            println!("skip {key}: {} is already live", path.display());
        } else {
            println!(
                "publish place {key}: {} differs or the live version is untracked",
                path.display()
            );
        }
    }
    Ok(())
}

pub fn run(
    p: &Project,
    s: &mut Store,
    cloud: &Cloud,
    place: Option<&str>,
    file: Option<&Path>,
    publication: Publication<'_>,
    reconcile: impl FnOnce(&mut Store) -> Result<()>,
) -> Result<()> {
    let command = match publication {
        Publication::Deploy => ReleaseCommand::Deploy,
        Publication::Publish => ReleaseCommand::Publish,
        Publication::Rollback(_, _) => ReleaseCommand::Rollback,
    };
    let rollback = match publication {
        Publication::Rollback(id, before) => Some((id, before)),
        _ => None,
    };
    let old = rollback
        .map(|(release, _)| {
            s.data
                .releases
                .iter()
                .find(|r| r.id == release)
                .context("unknown release in this universe")
        })
        .transpose()?;
    let keys = target_keys(p, place, file, old)?;
    let before_flag = rollback.is_some_and(|(_, before)| before);
    let rollback_id = rollback.map(|(id, _)| id);
    let active = s.data.active.as_ref();
    if let Some(a) = active {
        ensure!(
            command == a.command(),
            "release {} is unfinished; resume with rivet {} (see rivet recover for targets)",
            a.id,
            a.command().name()
        );
        ensure!(
            a.rollback_of.as_deref() == rollback_id
                && a.rollback_before == before_flag
                && if a.requested_places.is_empty() {
                    a.artifacts.keys().eq(keys.iter())
                } else {
                    matches!(publication, Publication::Deploy) && keys == a.requested_places
                },
            "release {} is unfinished; resume with the same targets",
            a.id
        );
    }
    let mut targets = Map::new();
    let mut sources = Map::new();
    let restore_dir = old.map(|_| tempfile::tempdir()).transpose()?;
    let work_keys = active.map_or_else(|| keys.clone(), |a| a.artifacts.keys().cloned().collect());
    for key in work_keys {
        let place = id(&p.places.get(&key).context("unknown target place")?.place_id)?;
        if let Some(r) = old {
            ensure!(
                r.artifacts.get(&key).is_some_and(|t| t.place_id == place),
                "place {key} is absent or its binding changed since release"
            );
        }
        cloud.verify(&p.universe(), &place)?;
        if let Some(a) = active {
            ensure!(
                a.artifacts[&key].place_id == place,
                "unfinished place binding changed"
            );
            if a.versions.contains_key(&key) || a.operations.contains_key(&key) {
                targets.insert(key.clone(), a.artifacts[&key].clone());
                continue;
            }
        }
        let (path, artifact) = match old.zip(restore_dir.as_ref()) {
            Some((r, dir)) => restore(s, cloud, r, &key, before_flag, dir.path())?,
            None => input(p, &key, file)?,
        };
        ensure!(
            active.is_none_or(|a| a.artifacts[&key] == artifact),
            "release is unfinished; supply the original build for {key} (digest or file type changed)"
        );
        targets.insert(key.clone(), artifact);
        sources.insert(key, path);
    }
    let mut previous_versions = Map::new();
    for (key, target) in &targets {
        let prior = match active.and_then(|r| r.predecessor(key)) {
            Some(saved) => saved.map(str::to_owned),
            None if sources.contains_key(key) => backup::published(cloud, &target.place_id)?,
            // Older releases may already have submitted a place without capturing its predecessor.
            None => continue,
        };
        previous_versions.insert(key.clone(), prior);
    }
    if let Some(a) = active {
        if let Some(baseline) = &a.before {
            backup::capture(
                p,
                cloud,
                &a.id,
                &targets,
                &previous_versions,
                Some(baseline),
            )?;
        }
        if a.previous_versions != previous_versions {
            s.data.active.as_mut().unwrap().previous_versions = previous_versions;
            s.save()?;
        }
        resume_submitted(s, cloud, command)?;
    } else {
        if matches!(publication, Publication::Deploy) {
            targets.retain(|key, artifact| {
                if already_live(s, artifact, previous_versions[key].as_deref()) {
                    println!(
                        "skip {key}: build is already live at version {}",
                        previous_versions[key].as_deref().unwrap()
                    );
                    sources.remove(key);
                    previous_versions.remove(key);
                    false
                } else {
                    true
                }
            });
            if targets.is_empty() {
                reconcile(s)?;
                println!("No place uploads needed.");
                return Ok(());
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        let before = if p.backup.before_publish {
            Some(backup::capture(
                p,
                cloud,
                &id,
                &targets,
                &previous_versions,
                None,
            )?)
        } else {
            None
        };
        reconcile(s)?;
        s.data.active = Some(Release {
            id,
            invocation: Some(Invocation {
                command,
                place: place.map(str::to_owned),
                file: file.map(Path::to_owned),
            }),
            closed_early: false,
            requested_places: if targets.len() < keys.len() {
                keys
            } else {
                Vec::new()
            },
            artifacts: targets.clone(),
            previous_versions,
            pre_upload_max_versions: Map::new(),
            versions: Map::new(),
            operations: Map::new(),
            before,
            legacy_archive: false,
            rollback_before: before_flag,
            restart: p.settings.restart_after_publish,
            restart_started: false,
            rollback_of: rollback_id.map(str::to_owned),
        });
        s.save()?;
    }
    let active = s.data.active.as_ref().unwrap();
    for key in sources.keys() {
        backup::recheck(
            cloud,
            key,
            &targets[key].place_id,
            &active.previous_versions,
        )?;
    }
    for (k, t) in targets {
        let active = s.data.active.as_ref().unwrap();
        if active.versions.contains_key(&k) {
            continue;
        }
        let path = sources
            .get(&k)
            .context("build is required to upload this place")?;
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        ensure!(hash(&bytes) == t.sha256, "build digest changed for {k}");
        let max_version = backup::recheck(
            cloud,
            &k,
            &t.place_id,
            &s.data.active.as_ref().unwrap().previous_versions,
        )?;
        let part = Part::bytes(bytes)
            .file_name(format!("{k}.{}", t.extension))
            .mime_str(if t.extension == "rbxl" {
                "application/octet-stream"
            } else {
                "application/xml"
            })?;
        let form =
            Cloud::asset_form(&json!({"assetId":t.place_id,"assetType":"Place","published":true}))?
                .part("fileContent", part);
        let active = s.data.active.as_mut().unwrap();
        active
            .pre_upload_max_versions
            .insert(k.clone(), max_version);
        active.operations.insert(k.clone(), "submitting".into());
        s.save()?;
        let response = match cloud.send(
            cloud
                .request(Method::PATCH, &format!("/assets/v1/assets/{}", t.place_id))
                .multipart(form),
        ) {
            Ok(response) => response,
            Err(error) => {
                if crate::cloud::rejected(&error) {
                    s.data.active.as_mut().unwrap().operations.remove(&k);
                    s.save()?;
                }
                return Err(error);
            }
        };
        let op = response["path"]
            .as_str()
            .context("missing publish operation path")?
            .to_owned();
        s.data
            .active
            .as_mut()
            .unwrap()
            .operations
            .insert(k.clone(), op.clone());
        s.save()?;
        wait_for_upload(s, cloud, &k, &op, false)?;
    }
    let active = s.data.active.as_mut().unwrap();
    if active.restart {
        ensure!(
            !active.restart_started,
            "restart outcome unknown; verify servers and run rivet recover"
        );
        active.restart_started = true;
        s.save()?;
        if let Err(error) = cloud.restart(&p.universe()) {
            if crate::cloud::rejected(&error) {
                s.data.active.as_mut().unwrap().restart_started = false;
                s.save()?;
            }
            return Err(error);
        }
    }
    let release = s.data.active.take().unwrap();
    let release_id = release.id.clone();
    s.data.releases.push(release);
    s.save()?;
    println!("release {release_id}");
    Ok(())
}

#[derive(Debug)]
pub struct RecoveryRequired(String);

impl std::fmt::Display for RecoveryRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "recovery_required: uncertain upload for {}; run rivet recover to inspect it",
            self.0
        )
    }
}

fn record_live_build(s: &mut Store, cloud: &Cloud, key: &str) -> Result<()> {
    let release = s.data.active.as_mut().context("no incomplete release")?;
    let version = crate::recovery::live_build_version(cloud, release, key)
        .with_context(|| RecoveryRequired(key.to_owned()))?;
    release.versions.insert(key.to_owned(), version.to_string());
    release.operations.remove(key);
    s.save()?;
    println!(
        "verified {key} live at v{version}: SHA-256 matches the submitted build; skipping upload"
    );
    Ok(())
}

fn resume_submitted(s: &mut Store, cloud: &Cloud, command: ReleaseCommand) -> Result<()> {
    let active = s.data.active.as_ref().context("no incomplete release")?;
    let pending: Vec<_> = active
        .operations
        .iter()
        .filter(|(key, _)| !active.versions.contains_key(*key))
        .map(|(key, op)| (key.clone(), op.clone(), active.uncertain_operation(op)))
        .collect();
    let auto_verify = command != ReleaseCommand::Rollback;
    for (key, op, uncertain) in pending {
        if uncertain {
            ensure!(
                auto_verify,
                "uncertain upload for {key}; run rivet recover to check Roblox"
            );
            record_live_build(s, cloud, &key)?;
        } else {
            wait_for_upload(s, cloud, &key, &op, auto_verify)?;
        }
    }
    Ok(())
}

fn wait_for_upload(
    s: &mut Store,
    cloud: &Cloud,
    key: &str,
    op: &str,
    verify_on_read_error: bool,
) -> Result<()> {
    let started = Instant::now();
    loop {
        let active = s.data.active.as_ref().context("no incomplete release")?;
        let status = match operation_status(cloud, op, &active.artifacts[key].place_id) {
            Ok(status) => status,
            Err(err) if verify_on_read_error => {
                eprintln!("could not verify {op} for {key} ({err:#}); checking live publication");
                return record_live_build(s, cloud, key);
            }
            Err(err) => return Err(err),
        };
        match record_status(s, key, status)? {
            UploadStatus::Published(_) => return Ok(()),
            UploadStatus::Failed(error) => bail!("publish failed for {key}: {error}"),
            UploadStatus::Pending => {}
        }
        ensure!(
            started.elapsed() < Duration::from_secs(300),
            "publish still pending; repeat command to resume"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

pub enum UploadStatus {
    Published(String),
    Pending,
    Failed(serde_json::Value),
}

pub fn operation_status(cloud: &Cloud, operation: &str, place_id: &str) -> Result<UploadStatus> {
    parse_operation_status(&cloud.operation(operation)?, place_id)
}

pub fn parse_operation_status(result: &serde_json::Value, place_id: &str) -> Result<UploadStatus> {
    if !result["error"].is_null() {
        ensure!(
            result["done"] == true,
            "Roblox has not confirmed a terminal operation error"
        );
        return Ok(UploadStatus::Failed(result["error"].clone()));
    }
    if result["done"] != true {
        return Ok(UploadStatus::Pending);
    }
    let asset = &result["response"];
    ensure!(
        asset["isPublished"] == true,
        "Roblox has not confirmed publication of place {place_id}"
    );
    if !asset["assetId"].is_null() {
        ensure!(
            id(&asset["assetId"])? == place_id,
            "published asset ID mismatch"
        );
    }
    Ok(UploadStatus::Published(id(&asset["revisionId"])?))
}

fn record_status(s: &mut Store, key: &str, status: UploadStatus) -> Result<UploadStatus> {
    let active = s.data.active.as_mut().context("no incomplete release")?;
    match &status {
        UploadStatus::Pending => return Ok(status),
        UploadStatus::Failed(_) => {
            active.operations.remove(key);
        }
        UploadStatus::Published(version) => {
            active.versions.insert(key.into(), version.clone());
        }
    }
    s.save()?;
    if let UploadStatus::Published(version) = &status {
        println!("published {key} version {version}");
    }
    Ok(status)
}

pub fn can_close(state: &crate::state::State, release: &str) -> Result<()> {
    if state
        .releases
        .iter()
        .any(|r| r.closed_early && r.id == release)
    {
        return Ok(());
    }
    let active = state.active.as_ref().context("no incomplete release")?;
    ensure!(active.id == release, "unfinished release is {}", active.id);
    ensure!(
        !active.restart_started || !active.restart,
        "verify the restart and run rivet recover before closing"
    );
    for (key, op) in &active.operations {
        if !active.versions.contains_key(key) {
            ensure!(
                !active.uncertain_operation(op),
                "uncertain upload for {key}; run rivet recover to check Roblox before closing"
            );
        }
    }
    Ok(())
}

pub fn close(s: &mut Store, release: &str, cloud: impl FnOnce() -> Result<Cloud>) -> Result<()> {
    can_close(&s.data, release)?;
    let Some(active) = s.data.active.as_ref().filter(|r| r.id == release) else {
        println!("release {release} already closed");
        return Ok(());
    };
    let pending: Vec<_> = active
        .operations
        .iter()
        .filter(|(key, _)| !active.versions.contains_key(*key))
        .map(|(key, op)| (key.clone(), op.clone()))
        .collect();
    if !pending.is_empty() {
        let c = cloud()?;
        for (key, op) in pending {
            let active = s.data.active.as_ref().context("no incomplete release")?;
            let status = operation_status(&c, &op, &active.artifacts[&key].place_id)?;
            match record_status(s, &key, status)? {
                UploadStatus::Pending => {
                    bail!(
                        "publish still pending for {key}; repeat the recovery action after it finishes"
                    )
                }
                UploadStatus::Failed(error) => println!("closing failed upload for {key}: {error}"),
                UploadStatus::Published(_) => {}
            }
        }
    }
    let mut record = s.data.active.take().unwrap();
    record.closed_early = true;
    s.data.releases.push(record);
    s.save()?;
    println!("closed release {release}");
    Ok(())
}
