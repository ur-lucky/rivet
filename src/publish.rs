use crate::{
    cloud::Cloud,
    config::{Map, Project, id},
    state::{Artifact, Release, Store, hash},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, blocking::multipart::Part};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
fn snapshot(
    p: &Project,
    s: &Store,
    place: Option<&str>,
    file: Option<&Path>,
) -> Result<Map<Artifact>> {
    let keys: Vec<_> = if let Some(k) = place {
        vec![k.to_owned()]
    } else {
        p.places.keys().cloned().collect()
    };
    ensure!(
        file.is_none() || keys.len() == 1,
        "--file requires one target place"
    );
    let mut out = Map::new();
    for k in keys {
        let cfg = p.places.get(&k).context("unknown place")?;
        let path = match file {
            Some(f) => PathBuf::from(f),
            None => p.path(
                cfg.file
                    .as_deref()
                    .with_context(|| format!("no file configured for {k}"))?,
            ),
        };
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            matches!(ext.as_str(), "rbxl" | "rbxlx"),
            "expected an rbxl or rbxlx place"
        );
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        ensure!(!bytes.is_empty(), "empty place file");
        let digest = hash(&bytes);
        s.put(&format!("objects/{digest}"), bytes)?;
        out.insert(
            k,
            Artifact {
                sha256: digest,
                place_id: id(&cfg.place_id)?,
                extension: ext,
            },
        );
    }
    Ok(out)
}
pub fn run(
    p: &Project,
    s: &mut Store,
    cloud: &Cloud,
    place: Option<&str>,
    file: Option<&Path>,
    rollback: Option<&str>,
) -> Result<()> {
    let targets = if let Some(r) = rollback {
        let old = s
            .data
            .releases
            .iter()
            .find(|x| x.id == r)
            .context("unknown release in this universe")?;
        let mut items = old.artifacts.clone();
        if let Some(k) = place {
            ensure!(items.contains_key(k), "place absent from release");
            items.retain(|n, _| n == k);
        }
        items
    } else {
        snapshot(p, s, place, file)?
    };
    for (k, t) in &targets {
        ensure!(
            p.places
                .get(k)
                .is_some_and(|c| id(&c.place_id).ok().as_ref() == Some(&t.place_id)),
            "place binding changed since release: {k}"
        );
        cloud.verify(&p.universe(), &t.place_id)?;
    }
    if let Some(active) = &s.data.active {
        ensure!(
            active.artifacts == targets && active.rollback_of.as_deref() == rollback,
            "release {} is unfinished; resume with the same targets and artifacts",
            active.id
        );
    } else {
        s.data.active = Some(Release {
            id: uuid::Uuid::new_v4().to_string(),
            artifacts: targets.clone(),
            versions: Map::new(),
            operations: Map::new(),
            restart: p.settings.restart_after_publish,
            restart_started: false,
            rollback_of: rollback.map(str::to_owned),
        });
        s.save()?;
    }
    for (k, t) in targets {
        if s.data.active.as_ref().unwrap().versions.contains_key(&k) {
            continue;
        }
        let operation = match s.data.active.as_ref().unwrap().operations.get(&k) {
            Some(op) if op == "submitting" => bail!(
                "uncertain upload for {k}; inspect Roblox version history, then use rivet recover-publish"
            ),
            Some(op) => op.clone(),
            None => {
                let bytes = s
                    .get(&format!("objects/{}", t.sha256))?
                    .context("archived bytes missing")?;
                ensure!(hash(&bytes) == t.sha256, "archive digest mismatch");
                let part = Part::bytes(bytes)
                    .file_name(format!("{k}.{}", t.extension))
                    .mime_str(if t.extension == "rbxl" {
                        "application/octet-stream"
                    } else {
                        "application/xml"
                    })?;
                let form = Cloud::asset_form(
                    &json!({"assetId":t.place_id,"assetType":"Place","published":true}),
                )?
                .part("fileContent", part);
                s.data
                    .active
                    .as_mut()
                    .unwrap()
                    .operations
                    .insert(k.clone(), "submitting".into());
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
                op
            }
        };
        let started = Instant::now();
        loop {
            let result = cloud.operation(&operation)?;
            if !result["error"].is_null() {
                s.data.active.as_mut().unwrap().operations.remove(&k);
                s.save()?;
                bail!("publish failed for {k}: {}", result["error"])
            }
            if result["done"] == true {
                let asset = &result["response"];
                ensure!(
                    asset["isPublished"] == true,
                    "Roblox has not confirmed publication of {k}"
                );
                let rev = id(&asset["revisionId"])?;
                if !asset["assetId"].is_null() {
                    ensure!(
                        id(&asset["assetId"])? == t.place_id,
                        "published asset ID mismatch"
                    );
                }
                s.data
                    .active
                    .as_mut()
                    .unwrap()
                    .versions
                    .insert(k.clone(), rev.clone());
                s.save()?;
                println!("published {k} version {rev}");
                break;
            }
            ensure!(
                started.elapsed() < Duration::from_secs(300),
                "publish still pending; repeat command to resume"
            );
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    let active = s.data.active.as_mut().unwrap();
    if active.restart {
        ensure!(
            !active.restart_started,
            "restart outcome unknown; verify servers and run recover-publish --ack-restart"
        );
        active.restart_started = true;
        s.save()?;
        cloud.restart(&p.universe())?;
    }
    let release = s.data.active.take().unwrap();
    let release_id = release.id.clone();
    s.data.releases.push(release);
    s.save()?;
    println!("release {release_id}");
    Ok(())
}
pub fn recover(
    s: &mut Store,
    place: Option<&str>,
    operation: Option<&str>,
    retry: bool,
    ack_restart: bool,
) -> Result<()> {
    let r = s.data.active.as_mut().context("no incomplete release")?;
    if ack_restart {
        ensure!(r.restart_started, "restart was never submitted");
        r.restart = false;
    } else {
        let k = place.context("--place required")?;
        ensure!(
            r.operations.get(k).map(String::as_str) == Some("submitting"),
            "no uncertain upload for this place"
        );
        if retry {
            r.operations.remove(k);
        } else {
            let op = operation
                .context("supply --operation or --retry after checking version history")?;
            ensure!(op.starts_with("operations/"), "invalid operation");
            r.operations.insert(k.into(), op.into());
        }
    }
    s.save()
}
