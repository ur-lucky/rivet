//! Opt-in recovery for a single versioned dev/staging place deployment.
//! Each attempt gets a new release ID but shares a budget with its predecessors.
use crate::{
    backup,
    cloud::Cloud,
    config::{Project, id},
    publish::{self, UploadStatus},
    state::{Release, ReleaseCommand, Store, hash},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const GRACE: u64 = 300;
const LIMIT: u8 = 3;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub run_id: u64,
    pub run_attempt: u64,
    pub sha: String,
    pub release_id: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempt {
    pub incident: String,
    pub number: u8,
    pub environment: String,
    pub source: Source,
    pub submitted_at: u64,
    pub uncertain_since: Option<u64>,
}

pub fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

pub fn lock_owner(p: &Project) -> Value {
    let var = |k| std::env::var(k).ok();
    json!({
        "token": uuid::Uuid::new_v4().to_string(), "environment": p.env,
        "universe": p.universe(), "repository": var("GITHUB_REPOSITORY"),
        "run_id": var("GITHUB_RUN_ID"), "run_attempt": var("GITHUB_RUN_ATTEMPT"),
        "workflow": var("GITHUB_WORKFLOW_REF"), "job": var("GITHUB_JOB"),
    })
}

fn checked<'a>(p: &Project, a: &'a Release, key: &str) -> Result<&'a Attempt> {
    let attempt = a
        .upload
        .as_ref()
        .context("legacy or untracked upload needs review")?;
    ensure!(
        matches!(p.env.as_str(), "dev" | "staging")
            && attempt.environment == p.env
            && a.command() == ReleaseCommand::Deploy
            && !a.closed_early
            && !a.restart_started
            && a.artifacts.len() == 1
            && a.requested_places.is_empty()
            && a.artifacts
                .get(key)
                .is_some_and(|t| p
                    .places
                    .get(key)
                    .is_some_and(|place| id(&place.place_id).ok().as_ref() == Some(&t.place_id)))
            && a.previous_versions.contains_key(key)
            && a.pre_upload_max_versions.contains_key(key)
            && (1..=LIMIT).contains(&attempt.number),
        "upload target or saved attempt needs review"
    );
    Ok(attempt)
}

fn due(attempt: &Attempt, time: u64) -> Result<(&'static str, u64)> {
    let at = attempt
        .uncertain_since
        .context("observe interrupted submission first")?
        .checked_add(GRACE)
        .context("invalid timestamp")?;
    Ok((
        if attempt.number >= LIMIT {
            "exhausted"
        } else if time < at {
            "wait"
        } else {
            "retry"
        },
        at,
    ))
}

fn unchanged(cloud: &Cloud, a: &Release, key: &str) -> Result<()> {
    let max = backup::recheck(cloud, key, &a.artifacts[key].place_id, &a.previous_versions)?;
    ensure!(
        a.pre_upload_max_versions.get(key) == Some(&max),
        "published history changed since submission"
    );
    Ok(())
}

// Validate the exact predecessor under the same writer lock used for sending.
// GitHub additionally checks branch tips and the published release immediately before invoking us.
pub fn prepare(
    p: &Project,
    s: &Store,
    cloud: &Cloud,
    keys: &[String],
    version: Option<&str>,
    source: Option<&str>,
    retry: Option<&str>,
) -> Result<Option<Attempt>> {
    let Some(raw) = source else {
        ensure!(retry.is_none(), "--retry-upload requires --upload-source");
        return Ok(None);
    };
    let source: Source = serde_json::from_str(raw).context("invalid upload source")?;
    ensure!(
        matches!(p.env.as_str(), "dev" | "staging")
            && keys.len() == 1
            && source.sha.len() == 40
            && source.sha.bytes().all(|b| b.is_ascii_hexdigit())
            && source.run_id > 0
            && source.run_attempt > 0
            && (if p.env == "dev" {
                source.release_id.is_none()
            } else {
                source.release_id.is_some_and(|n| n > 0)
            }),
        "tracked uploads require one dev or staging place and a verified build source"
    );
    let v = semver::Version::parse(version.context("tracked deploy requires a version")?)?;
    ensure!(
        if p.env == "dev" {
            v.pre.as_str().starts_with("dev.")
        } else {
            v.pre.as_str().starts_with("rc.")
        },
        "tracked deployment must use a dev or rc prerelease version"
    );
    let mut next = Attempt {
        incident: uuid::Uuid::new_v4().to_string(),
        number: 1,
        environment: p.env.clone(),
        source,
        submitted_at: 0,
        uncertain_since: None,
    };
    let Some(a) = &s.data.active else {
        ensure!(retry.is_none(), "stale retry, release is no longer active");
        return Ok(Some(next));
    };
    let key = &keys[0];
    if let Some(expected) = retry {
        let prior = checked(p, a, key)?;
        ensure!(
            a.id == expected
                && a.versions.is_empty()
                && a.operations.len() == 1
                && a.operations.get(key).map(String::as_str) == Some("submitting")
                && a.upload_rejected == Some(false),
            "retry does not match an uncertain submission"
        );
        ensure!(
            due(prior, now()?)?.0 == "retry",
            "upload is waiting or retry limit reached"
        );
        let old = semver::Version::parse(a.deploy_version.as_deref().context("no saved version")?)?;
        if v == old {
            ensure!(
                next.source == prior.source,
                "same version requires the original source"
            );
        } else {
            ensure!(v.cmp_precedence(&old).is_gt(), "replacement must be newer");
            if p.env == "staging" {
                ensure!(
                    (v.major, v.minor, v.patch) == (old.major, old.minor, old.patch)
                        && v.pre.as_str().starts_with("rc.")
                        && old.pre.as_str().starts_with("rc.")
                        && next.source.release_id != prior.source.release_id,
                    "replacement must be a higher candidate for this version"
                );
            }
        }
        unchanged(cloud, a, key)?;
        next.incident = prior.incident.clone();
        next.number = prior.number + 1;
    } else if !publish::can_supersede(Some(a), keys, version) {
        bail!("unfinished deployment, inspect upload-status first");
    }
    Ok(Some(next))
}

pub fn observe(s: &mut Store, key: &str) -> Result<()> {
    if let Some(a) = &mut s.data.active
        && a.operations.get(key).is_some_and(|op| op == "submitting")
        && let Some(attempt) = &mut a.upload
        && attempt.uncertain_since.is_none()
    {
        attempt.uncertain_since = Some(now()?);
        s.save()?;
    }
    Ok(())
}

pub fn report(p: &Project, key: &str, observe_interruption: bool) -> Result<Value> {
    let mut store = if observe_interruption {
        Store::open(p)?
    } else {
        Store::read_only(p)?
    };
    if observe_interruption && let Some(a) = &store.data.active {
        checked(p, a, key)?;
        observe(&mut store, key)?;
    }
    let Some(a) = &store.data.active else {
        return Ok(json!({"action":"idle","last":store.data.releases.last()}));
    };
    let attempt = checked(p, a, key)?;
    let cloud = Cloud::new()?;
    let target = &a.artifacts[key];
    cloud.verify(&p.universe(), &target.place_id)?;
    let mut next_at = None;
    let action = if a.versions.contains_key(key) {
        "resume"
    } else if let Some(op) = a.operations.get(key) {
        if op != "submitting" {
            match publish::operation_status(&cloud, op, &target.place_id)? {
                UploadStatus::Pending => "pending",
                UploadStatus::Published(_) | UploadStatus::Failed(_) => "resume",
            }
        } else {
            let history = backup::published_history(&cloud, &target.place_id)?;
            let floor = a.pre_upload_max_versions[key];
            if let Some(live) = history.current.filter(|v| *v > floor) {
                ensure!(
                    hash(&cloud.place_bytes(&target.place_id, &live.to_string())?) == target.sha256
                        && backup::published_history(&cloud, &target.place_id)?.current
                            == Some(live),
                    "unexpected live version, review required"
                );
                "resume"
            } else {
                unchanged(&cloud, a, key)?;
                if attempt.uncertain_since.is_none() {
                    "observe"
                } else {
                    let (decision, at) = due(attempt, now()?)?;
                    next_at = Some(at);
                    decision
                }
            }
        }
    } else if a.upload_rejected == Some(true) && attempt.number == 1 {
        "rejected"
    } else {
        "review"
    };
    Ok(json!({"action":action,"next_at":next_at,"attempts_left":LIMIT-attempt.number,"active":a}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_uncertain_attempt_waits_five_minutes_and_three_is_final() {
        let mut a = Attempt {
            incident: "a".into(),
            number: 1,
            environment: "dev".into(),
            source: Source {
                run_id: 1,
                run_attempt: 1,
                sha: "a".repeat(40),
                release_id: None,
            },
            submitted_at: 0,
            uncertain_since: None,
        };
        assert!(due(&a, 500).is_err());
        for i in 1..=2 {
            a.number = i;
            let start = 1000 * u64::from(i);
            a.uncertain_since = Some(start);
            assert_eq!(due(&a, start + 299).unwrap().0, "wait");
            assert_eq!(due(&a, start + 300).unwrap().0, "retry");
        }
        a.number = 3;
        assert_eq!(due(&a, 9999).unwrap().0, "exhausted");
    }
}
