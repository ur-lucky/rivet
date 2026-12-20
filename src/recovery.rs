use crate::{
    backup,
    catalog::{self, Kind},
    cloud::{Cloud, valid_operation},
    config::Project,
    publish,
    state::{Artifact, Release, State, Store, hash},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use std::path::Path;

#[derive(Args)]
pub struct Recover {
    /// Apply the selected action after checking the current checkpoints
    #[arg(long, global = true)]
    apply: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Clear a catalog create checkpoint after verifying the item is absent
    ClearCreate {
        kind: Kind,
        key: String,
        #[arg(
            long,
            required_unless_present = "checked_dashboard",
            conflicts_with = "checked_dashboard"
        )]
        confirmed_absent: bool,
        /// Confirm absence of a badge in Creator Dashboard, including disabled badges
        #[arg(long)]
        checked_dashboard: bool,
    },
    /// Resolve an artwork submission after reviewing the uploaded images in Creator Dashboard
    Artwork {
        checkpoint: String,
        /// Roblox image asset ID or approved Home thumbnail ID
        #[arg(
            long,
            required_unless_present = "confirmed_absent",
            conflicts_with = "confirmed_absent"
        )]
        id: Option<String>,
        /// Confirm the submission did not create an asset and allow a retry
        #[arg(long)]
        confirmed_absent: bool,
    },
    /// Resolve an upload with an unknown outcome after inspecting Roblox version history
    Upload {
        release: String,
        place: String,
        /// Verify a completed Roblox operation against the original build
        #[arg(
            long,
            required_unless_present_any = ["retry", "version"],
            conflicts_with_all = ["retry", "version"],
            value_name = "operations/ID"
        )]
        operation: Option<String>,
        /// Record a numbered publication after verifying its place, history and SHA-256
        #[arg(long, conflicts_with = "retry")]
        version: Option<u64>,
        /// Permit another upload on resume after confirming the earlier one failed
        #[arg(long)]
        retry: bool,
    },
    /// Acknowledge a verified restart so resuming the release skips a second restart
    AckRestart { release: String },
    /// Close an unfinished release and retain its confirmed place versions
    Close { release: String },
}

fn quote(s: &str) -> String {
    let escaped = if cfg!(windows) {
        s.replace('\'', "''")
    } else {
        s.replace('\'', "'\\''")
    };
    format!("'{escaped}'")
}

fn context(p: &Project, config: Option<&Path>) -> String {
    let mut cmd = format!("rivet --env {}", p.env);
    if let Some(path) = config {
        cmd.push_str(&format!(" --config {}", quote(&path.to_string_lossy())));
    }
    cmd
}

fn resume_command(cmd: &str, r: &Release) -> String {
    let mut resume = format!("{cmd} {}", r.command().name());
    if let Some(version) = &r.deploy_version {
        resume.push_str(&format!(" --version {}", quote(version)));
    }
    if let Some(source) = &r.rollback_of {
        resume.push_str(&format!(" {}", quote(source)));
        if r.rollback_before {
            resume.push_str(" --before");
        }
    }
    if let Some(invocation) = &r.invocation {
        if let Some(place) = &invocation.place {
            resume.push_str(&format!(" --place {place}"));
        }
        if let Some(file) = &invocation.file {
            resume.push_str(&format!(" --file {}", quote(&file.to_string_lossy())));
        }
    } else if r.requested_places.is_empty() && r.artifacts.len() == 1 {
        let key = r.artifacts.keys().next().unwrap();
        resume.push_str(&format!(" --place {key}"));
    }
    resume
}

fn baseline(release: &Release, key: &str) -> Result<u64> {
    release.pre_upload_max_versions.get(key).copied()
        .context("missing pre-upload version checkpoint; this release cannot identify new versions by history alone")
}

fn matches_build(cloud: &Cloud, artifact: &Artifact, version: u64) -> Result<bool> {
    let bytes = cloud.place_bytes(&artifact.place_id, &version.to_string())?;
    Ok(hash(&bytes) == artifact.sha256)
}

fn newer_versions(
    history: &backup::PublishedHistory,
    floor: u64,
) -> impl Iterator<Item = u64> + '_ {
    history
        .versions
        .range((std::ops::Bound::Excluded(floor), std::ops::Bound::Unbounded))
        .rev()
        .copied()
        .filter(move |v| Some(*v) != history.current)
}

// Called with the state writer lock. Only the current publication may finish a release automatically.
pub fn live_build_version(cloud: &Cloud, release: &Release, key: &str) -> Result<u64> {
    let floor = baseline(release, key)?;
    let artifact = &release.artifacts[key];
    let mut mismatch = None;
    for delay in [0, 1, 2] {
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_secs(delay));
        }
        let history = backup::published_history(cloud, &artifact.place_id)?;
        ensure!(
            history.current.is_some() || history.versions.is_empty(),
            "published history does not identify the live version of {key}"
        );
        if let Some(live) = history.current.filter(|v| *v > floor) {
            if mismatch != Some(live) && matches_build(cloud, artifact, live)? {
                // Studio may publish while the numbered version downloads.
                if backup::published_history(cloud, &artifact.place_id)?.current == Some(live) {
                    return Ok(live);
                }
                continue;
            }
            mismatch = Some(live);
        }
        if delay == 2 {
            for version in newer_versions(&history, floor) {
                if matches_build(cloud, artifact, version)? {
                    bail!(
                        "build matches superseded v{version}; Roblox is live on v{}",
                        history.current.unwrap()
                    );
                }
            }
            if let Some(live) = history.current.filter(|v| *v > floor) {
                bail!("live v{live} does not match the saved build SHA-256");
            }
            bail!("no newer live publication is visible after the recorded baseline");
        }
    }
    bail!("the live version changed during verification")
}

fn verify_recovered_version(cloud: &Cloud, r: &Release, key: &str, version: u64) -> Result<()> {
    let artifact = &r.artifacts[key];
    ensure!(
        version > baseline(r, key)?,
        "v{version} is not newer than the pre-upload version for {key}"
    );
    let history = backup::published_history(cloud, &artifact.place_id)?;
    ensure!(
        history.versions.contains(&version),
        "v{version} is absent from published history for {key}"
    );
    ensure!(
        matches_build(cloud, artifact, version)?,
        "v{version} does not match the release SHA-256 for {key}"
    );
    Ok(())
}

fn completed_version(cloud: &Cloud, op: &str, place_id: &str) -> Result<u64> {
    let result = cloud.operation(op)?;
    match publish::parse_operation_status(&result, place_id)? {
        publish::UploadStatus::Published(v) => {
            ensure!(
                !result["response"]["assetId"].is_null(),
                "operation lacks a confirmed place ID"
            );
            Ok(v.parse()?)
        }
        publish::UploadStatus::Pending => {
            bail!("{op} is still pending; rerun recovery when it finishes")
        }
        publish::UploadStatus::Failed(error) => {
            bail!("{op} failed ({error}); verify the uncertain upload before using --retry")
        }
    }
}

fn inspect_upload(cloud: &Cloud, release: &Release, key: &str, op: &str, cmd: &str) -> Result<()> {
    let artifact = &release.artifacts[key];
    if !release.uncertain_operation(op) {
        match publish::operation_status(cloud, op, &artifact.place_id) {
            Ok(publish::UploadStatus::Published(version)) => {
                println!(
                    "    Roblox confirmed publication as v{version}. Resume to record it without uploading again."
                );
                return Ok(());
            }
            Ok(publish::UploadStatus::Pending) => {
                println!("    Roblox is still processing this upload. Wait or resume to poll it.");
                return Ok(());
            }
            Ok(publish::UploadStatus::Failed(error)) => {
                println!(
                    "    Roblox confirmed the upload failed ({error}). Resume to clear the failed operation, then rerun to retry."
                );
                return Ok(());
            }
            Err(err) => {
                println!("    Could not verify {op} ({err:#}). Checking published history.")
            }
        }
    }
    let floor = baseline(release, key)?;
    let history = backup::published_history(cloud, &artifact.place_id)?;
    // Prefer the live version, then check newer-than-baseline publications that Studio may have superseded.
    let live = history.current.filter(|v| *v > floor);
    let newer = newer_versions(&history, floor);
    let mut checked = 0;
    for version in live.into_iter().chain(newer) {
        checked += 1;
        if matches_build(cloud, artifact, version)? {
            let status = match history.current {
                Some(v) if v == version => " and is live",
                Some(_) => " and has since been superseded",
                None => "",
            };
            println!(
                "    Build found: published v{version} matches the release SHA-256{status}. The same bytes could have been published by another writer. Do not retry this upload."
            );
            println!(
                "    To record this match: {cmd} recover upload {} {key} --version {version} --apply",
                release.id
            );
            return Ok(());
        }
    }
    if checked == 0 {
        println!(
            "    No newer published version is visible after the recorded baseline. The request may still be processing."
        );
    } else {
        println!(
            "    Checked {checked} newer published version(s); none matched the release SHA-256. Another publisher or a change in the downloaded bytes could explain the difference."
        );
    }
    println!("    Outcome unknown. Recheck before retrying; history alone cannot confirm failure.");
    Ok(())
}

fn report(state: &State, cmd: &str, check_roblox: bool) {
    println!("Recovery for universe {}", state.universe);
    let pending_art = state
        .media
        .iter()
        .filter(|(_, entry)| entry["submitting"] == true);
    if state.pending_creates.is_empty()
        && state.active.is_none()
        && pending_art.clone().next().is_none()
    {
        println!("Nothing needs recovery.");
        return;
    }
    for (key, entry) in pending_art {
        println!("Uncertain artwork {key} ({}).", entry["file"]);
        println!("  Check Creator Dashboard. If found: {cmd} recover artwork {key} --id ID");
        println!("  If verified absent: {cmd} recover artwork {key} --confirmed-absent");
    }
    for (label, name) in &state.pending_creates {
        println!("Uncertain create {label} ({name:?}).");
        let Some((section, key)) = label.split_once('.') else {
            continue;
        };
        let (kind, confirmation) = match section {
            "badges" => {
                println!("  Check Creator Dashboard for disabled badges.");
                ("badge", "--checked-dashboard")
            }
            "gamePasses" => ("pass", "--confirmed-absent"),
            "products" => ("product", "--confirmed-absent"),
            _ => continue,
        };
        println!("  Review: {cmd} discover {kind}");
        println!("  If found: {cmd} adopt {kind} {key} ROBLOX_ID");
        println!("  If verified absent: {cmd} recover clear-create {kind} {key} {confirmation}");
    }
    if let Some(r) = &state.active {
        let id = &r.id;
        println!("Unfinished release {id}");
        if r.upload_rejected == Some(true) {
            println!("  Roblox rejected the last upload.");
        }
        if let Some(source) = &r.rollback_of {
            if r.rollback_before {
                println!("  Restoring the versions replaced by release {source}.");
            } else {
                println!("  Restoring the versions published by release {source}.");
            }
        }
        let cloud = std::cell::OnceCell::new();
        for (key, artifact) in &r.artifacts {
            print!("  {key} (place {}): ", artifact.place_id);
            match (
                r.versions.get(key),
                r.operations.get(key).map(String::as_str),
            ) {
                (Some(version), _) => println!("published version {version}."),
                (None, Some(op)) => {
                    if r.uncertain_operation(op) {
                        println!("uncertain upload.");
                    } else {
                        println!("awaiting confirmation for {op} in saved state.");
                    }
                    if check_roblox {
                        let result = match cloud.get_or_init(Cloud::new) {
                            Ok(client) => inspect_upload(client, r, key, op, cmd),
                            Err(err) => Err(anyhow::anyhow!("{err:#}")),
                        };
                        if let Err(err) = result {
                            println!(
                                "    Outcome unknown. Roblox verification unavailable: {err:#}. Recheck before retrying."
                            );
                        }
                    }
                    if r.uncertain_operation(op) {
                        let candidate = if valid_operation(op) {
                            op
                        } else {
                            "operations/ID"
                        };
                        println!(
                            "    To verify a known operation: {cmd} recover upload {id} {key} --operation {candidate}"
                        );
                    }
                }
                (None, None) => {
                    println!("no upload recorded. Expected SHA-256 {}.", artifact.sha256)
                }
            }
        }
        if r.restart && r.restart_started {
            println!(
                "  Restart outcome unknown. After verifying it: {cmd} recover ack-restart {id}"
            );
        } else if r.restart {
            println!("  Server restart pending after publication.");
        }
        let targets: Vec<_> = if r.requested_places.is_empty() {
            r.artifacts.keys().cloned().collect()
        } else {
            r.requested_places.clone()
        };
        println!("  Original targets: {}", targets.join(", "));
        println!("  To continue: {}", resume_command(cmd, r));
        if r.invocation.is_none() && r.rollback_of.is_none() {
            println!(
                "  This older checkpoint did not save build paths. Supply the original build if the configured file differs."
            );
        }
        if publish::can_close(state, id).is_ok() {
            println!(
                "  To stop, check outstanding operations and keep confirmed versions: {cmd} recover close {id}"
            );
        }
    }
    println!("Each rivet recover action is a preview until you add --apply.");
}

fn active<'a>(state: &'a State, id: &str) -> Result<&'a Release> {
    let r = state.active.as_ref().context("no incomplete release")?;
    ensure!(r.id == id, "unfinished release is {}", r.id);
    Ok(r)
}

impl Action {
    fn preview(&self, state: &State) -> Result<()> {
        match self {
            Self::Artwork { checkpoint, id, .. } => {
                ensure!(
                    state
                        .media
                        .get(checkpoint)
                        .is_some_and(|v| v["submitting"] == true),
                    "no uncertain artwork submission for {checkpoint}"
                );
                if let Some(id) = id {
                    println!("Selected action: verify and use artwork {id} for {checkpoint}.");
                } else {
                    println!(
                        "Selected action: clear {checkpoint} so the next run can submit the artwork again."
                    );
                }
            }
            Self::ClearCreate {
                kind,
                key,
                confirmed_absent,
                checked_dashboard,
            } => {
                let label = format!("{}.{key}", kind.key());
                ensure!(
                    state.pending_creates.contains_key(&label),
                    "no pending creation for {label}"
                );
                if matches!(kind, Kind::Badge) {
                    ensure!(
                        *checked_dashboard,
                        "check Creator Dashboard for disabled badges, then use --checked-dashboard if absent"
                    );
                } else {
                    ensure!(*confirmed_absent, "confirm absence with --confirmed-absent");
                }
                println!(
                    "Selected action: check the Roblox catalog and clear the pending creation for {label} if absent."
                );
            }
            Self::Upload {
                release,
                place,
                operation,
                version,
                ..
            } => {
                let r = active(state, release)?;
                ensure!(
                    r.artifacts.contains_key(place)
                        && !r.versions.contains_key(place)
                        && r.operations.contains_key(place),
                    "no uncertain upload for {place}"
                );
                if !r.uncertain_operation(&r.operations[place]) {
                    println!(
                        "Applying first checks whether the saved Roblox operation is still available."
                    );
                }
                if let Some(op) = operation {
                    ensure!(valid_operation(op), "invalid Roblox operation path {op}");
                    println!(
                        "Selected action: check {op} and record its completed version only if it matches the saved build for {place}."
                    );
                } else if let Some(v) = version {
                    println!(
                        "Selected action: verify published v{v} against the saved build for {place} and record the match."
                    );
                } else {
                    println!(
                        "Selected action: clear the uncertain upload for {place}. Resuming the release will retry it."
                    );
                }
            }
            Self::AckRestart { release } => {
                let r = active(state, release)?;
                ensure!(
                    r.restart && r.restart_started,
                    "no uncertain restart for release {release}"
                );
                println!("Selected action: record the restart acknowledgement for {release}.");
            }
            Self::Close { release } => {
                publish::can_close(state, release)?;
                println!(
                    "Selected action: close release {release}, checking outstanding operations and keeping confirmed versions."
                );
            }
        }
        Ok(())
    }

    // Called with the writer lock and freshly validated checkpoints.
    fn apply(&self, p: &Project, store: &mut Store) -> Result<()> {
        match self {
            Self::Artwork { checkpoint, id, .. } => {
                if let Some(id) = id {
                    let entry = crate::media::recover_artwork(p, &Cloud::new()?, checkpoint, id)?;
                    store.data.media.insert(checkpoint.clone(), entry);
                } else {
                    store.data.media.remove(checkpoint);
                }
            }
            Self::ClearCreate { kind, key, .. } => {
                let label = format!("{}.{key}", kind.key());
                let name = &store.data.pending_creates[&label];
                let live = catalog::list(&Cloud::new()?, &p.universe(), *kind)?;
                ensure!(
                    !live.iter().any(|r| r["name"] == *name),
                    "matching item exists; review and adopt it"
                );
                store.data.pending_creates.remove(&label);
            }
            Self::Upload {
                place,
                operation,
                version,
                ..
            } => {
                let r = store
                    .data
                    .active
                    .as_mut()
                    .context("no incomplete release")?;
                let saved = &r.operations[place];
                if !r.uncertain_operation(saved) {
                    // A responding operation remains authoritative. Explicit retries require an expired ID.
                    match publish::operation_status(
                        &Cloud::new()?,
                        saved,
                        &r.artifacts[place].place_id,
                    ) {
                        Ok(_) => bail!(
                            "Roblox still reports the status of {saved}; resume the original command"
                        ),
                        Err(err) if operation.is_none() && version.is_none() => {
                            ensure!(
                                err.downcast_ref::<crate::cloud::ApiError>()
                                    .is_some_and(|e| matches!(e.status.as_u16(), 404 | 410)),
                                "cannot clear {saved}: Roblox has not confirmed the operation ID is unavailable ({err:#})"
                            );
                        }
                        Err(_) => {}
                    }
                }
                if operation.is_some() || version.is_some() {
                    let cloud = Cloud::new()?;
                    let v = if let Some(op) = operation {
                        completed_version(&cloud, op, &r.artifacts[place].place_id)?
                    } else {
                        version.context("missing recovery version")?
                    };
                    verify_recovered_version(&cloud, r, place, v)?;
                    r.versions.insert(place.clone(), v.to_string());
                }
                r.operations.remove(place);
            }
            Self::AckRestart { .. } => {
                store
                    .data
                    .active
                    .as_mut()
                    .context("no incomplete release")?
                    .restart = false;
            }
            Self::Close { release } => {
                return publish::close(store, release, Cloud::new);
            }
        }
        store.save()?;
        println!("Recovery checkpoint saved.");
        Ok(())
    }
}

pub fn run(p: &Project, config: Option<&Path>, options: &Recover) -> Result<()> {
    let snapshot = Store::snapshot(p)?;
    report(&snapshot, &context(p, config), options.action.is_none());
    let Some(action) = &options.action else {
        ensure!(!options.apply, "--apply requires a recovery action");
        return Ok(());
    };
    action.preview(&snapshot)?;
    if options.apply {
        let mut store = Store::open(p)?;
        ensure!(
            store.data.active == snapshot.active
                && store.data.pending_creates == snapshot.pending_creates
                && store.data.media == snapshot.media,
            "recovery checkpoints changed since inspection; run rivet recover again"
        );
        action.apply(p, &mut store)?;
    }
    Ok(())
}
