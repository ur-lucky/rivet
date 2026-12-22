use crate::{
    config::{BackendKind, Map, Project},
    gist::Gist,
};
use anyhow::{Context, Result, ensure};
use object_store::{
    ObjectStore, PutMode, UpdateVersion,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path as Key,
    signer::Signer,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tokio::runtime::Runtime;

// Older writers discard unknown release fields when saving the entire state file.
const STATE_SCHEMA: u32 = 8;

pub fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Binding {
    pub id: String,
    pub icon_hash: Option<String>,
    pub icon_asset_id: Option<String>,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub place_id: String,
    pub sha256: String,
    pub extension: String,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct PriorVersion {
    pub version: String,
    pub sha256: String,
    pub file: String,
}
fn legacy_archive_default() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseCommand {
    Deploy,
    Publish,
    Rollback,
}
impl ReleaseCommand {
    pub fn name(self) -> &'static str {
        match self {
            Self::Deploy => "deploy",
            Self::Publish => "publish",
            Self::Rollback => "rollback",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub command: ReleaseCommand,
    pub place: Option<String>,
    pub file: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Release {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<crate::upload::Attempt>,
    // Code generation can run again while this deploy is waiting for a retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_version: Option<String>,
    // None identifies old checkpoints that did not distinguish rejection from manual recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_rejected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation: Option<Invocation>,
    #[serde(default)]
    pub closed_early: bool,
    pub artifacts: Map<Artifact>,
    // A partial deploy resumes its original selection while only publishing changed artifacts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_places: Vec<String>,
    // A null value records a first publish. A missing key predates history tracking.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub previous_versions: Map<Option<String>>,
    // Highest published revision observed immediately before each submission, including superseded ones.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub pre_upload_max_versions: Map<u64>,
    pub versions: Map<String>,
    pub operations: Map<String>,
    pub restart: bool,
    pub restart_started: bool,
    pub rollback_of: Option<String>,
    #[serde(default)]
    pub rollback_before: bool,
    #[serde(default = "legacy_archive_default")]
    pub legacy_archive: bool,
    // Optional file backups, including checkpoints written by earlier Rivet versions.
    #[serde(default)]
    pub before: Option<Map<Option<PriorVersion>>>,
}
impl Release {
    pub fn command(&self) -> ReleaseCommand {
        if let Some(invocation) = &self.invocation {
            invocation.command
        } else if self.rollback_of.is_some() {
            ReleaseCommand::Rollback
        } else if !self.requested_places.is_empty() {
            ReleaseCommand::Deploy
        } else {
            // Older publishers did not distinguish publish from a fully reconciled deploy.
            ReleaseCommand::Publish
        }
    }

    pub fn uncertain_operation(&self, op: &str) -> bool {
        // Pre-schema-5 state did not distinguish operator-supplied IDs from upload responses.
        op == "submitting" || self.invocation.is_none()
    }

    pub fn predecessor(&self, key: &str) -> Option<Option<&str>> {
        self.previous_versions
            .get(key)
            .map(Option::as_deref)
            .or_else(|| {
                self.before
                    .as_ref()?
                    .get(key)
                    .map(|prior| prior.as_ref().map(|v| v.version.as_str()))
            })
    }
}
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub schema: u32,
    pub universe: String,
    pub bindings: Map<Map<Binding>>,
    pub pending_creates: Map<String>,
    pub media: Map<Value>,
    pub applied: Map<String>,
    pub managed_fields: Map<serde_json::Map<String, Value>>,
    pub releases: Vec<Release>,
    pub active: Option<Release>,
    pub generated_version: Option<String>,
    pub generated_commit: Option<String>,
    pub needs_codegen: bool,
}
enum Storage {
    Gist(Gist),
    Local {
        dir: PathBuf,
        _lock: Option<File>,
    },
    Cloud {
        api: Box<AmazonS3>,
        rt: Runtime,
        prefix: String,
        lock_etag: Option<String>,
        state_version: RefCell<Option<UpdateVersion>>,
    },
}
pub struct Store {
    backend: Storage,
    writable: bool,
    pub data: State,
    // A shared file can appear in multiple galleries. Retry at most once per invocation.
    pub failed_images_this_run: BTreeSet<String>,
}
impl Storage {
    fn open(p: &Project, lock: bool) -> Result<Self> {
        let ns = format!("universes/{}", p.universe());
        let backend = if p.state.kind() == BackendKind::Gist {
            Storage::Gist(Gist::open(p.state.gist_id.as_deref(), &p.universe(), lock)?)
        } else if let Some(bucket) = &p.state.bucket {
            let mut builder = AmazonS3Builder::from_env().with_bucket_name(bucket);
            if let Some(region) = &p.state.region {
                builder = builder.with_region(region);
            }
            if let Some(endpoint) = &p.state.endpoint {
                builder = builder
                    .with_allow_http(
                        endpoint.starts_with("http://localhost:")
                            || endpoint.starts_with("http://127.0.0.1:"),
                    )
                    .with_endpoint(endpoint);
            }
            let api = Box::new(builder.build()?);
            let rt = Runtime::new()?;
            let prefix = format!(
                "{}/{}",
                p.state
                    .prefix
                    .as_deref()
                    .unwrap_or("rivet")
                    .trim_matches('/'),
                ns
            );
            let lock_etag = if lock {
                let key = Key::parse(format!("{prefix}/lock"))?;
                let owner = crate::upload::lock_owner(p);
                let result = rt
                    .block_on(api.put_opts(
                        &key,
                        serde_json::to_vec(&owner)?.into(),
                        PutMode::Create.into(),
                    ))
                    .context(
                        "acquiring exclusive S3 state lock; for an abandoned lock see README",
                    )?;
                Some(result.e_tag.context("S3 lock has no ETag")?)
            } else {
                None
            };
            Storage::Cloud {
                api,
                rt,
                prefix,
                lock_etag,
                state_version: RefCell::new(None),
            }
        } else {
            let dir = p.root.join(".rivet").join(ns);
            let lock = if lock {
                fs::create_dir_all(&dir)?;
                let lock = File::options()
                    .create(true)
                    .read(true)
                    .write(true)
                    .truncate(false)
                    .open(dir.join("lock"))?;
                lock.try_lock()
                    .context("another Rivet process owns this universe lock")?;
                Some(lock)
            } else {
                None
            };
            Storage::Local { dir, _lock: lock }
        };
        Ok(backend)
    }
    fn load(&self, p: &Project) -> Result<State> {
        Ok(match self.get("state.json")? {
            Some(bytes) => {
                let mut s: State = serde_json::from_slice(&bytes)?;
                ensure!(
                    (1..=STATE_SCHEMA).contains(&s.schema) && s.universe == p.universe(),
                    "state schema or universe mismatch"
                );
                s.schema = STATE_SCHEMA;
                s
            }
            None => State {
                schema: STATE_SCHEMA,
                universe: p.universe(),
                ..State::default()
            },
        })
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Storage::Gist(gist) => {
                ensure!(key == "state.json", "Gist stores metadata only");
                gist.read()
            }
            Storage::Local { dir, .. } => match fs::read(dir.join(key)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
            Storage::Cloud {
                api,
                rt,
                prefix,
                state_version,
                ..
            } => rt.block_on(async {
                match api.get(&Key::parse(format!("{prefix}/{key}"))?).await {
                    Ok(r) => {
                        if key == "state.json" {
                            *state_version.borrow_mut() = Some(UpdateVersion {
                                version: r.meta.version.clone(),
                                e_tag: r.meta.e_tag.clone(),
                            });
                        }
                        Ok(Some(r.bytes().await?.to_vec()))
                    }
                    Err(object_store::Error::NotFound { .. }) => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }),
        }
    }
}
impl Store {
    pub fn snapshot(p: &Project) -> Result<State> {
        Storage::open(p, false)?.load(p)
    }
    pub fn open(p: &Project) -> Result<Self> {
        Self::load(p, true)
    }
    pub fn read_only(p: &Project) -> Result<Self> {
        Self::load(p, false)
    }
    fn load(p: &Project, writable: bool) -> Result<Self> {
        let backend = Storage::open(p, writable)?;
        Ok(Self {
            data: backend.load(p)?,
            backend,
            writable,
            failed_images_this_run: BTreeSet::new(),
        })
    }
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.backend.get(key)
    }
    pub fn put(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        ensure!(self.writable, "cannot write to a read-only state snapshot");
        match &self.backend {
            Storage::Gist(gist) => {
                ensure!(key == "state.json", "Gist stores metadata only");
                gist.save(&bytes)
            }
            Storage::Local { dir, .. } => atomic(&dir.join(key), &bytes),
            Storage::Cloud {
                api,
                rt,
                prefix,
                lock_etag,
                state_version,
            } => {
                let lock = Key::parse(format!("{prefix}/lock"))?;
                let current = rt.block_on(api.get(&lock))?;
                ensure!(
                    lock_etag.is_some() && current.meta.e_tag == *lock_etag,
                    "S3 lock owner changed"
                );
                let path = Key::parse(format!("{prefix}/{key}"))?;
                if key == "state.json" {
                    let mode = state_version
                        .borrow()
                        .clone()
                        .map_or(PutMode::Create, PutMode::Update);
                    let saved = rt
                        .block_on(api.put_opts(&path, bytes.into(), mode.into()))
                        .context("saving checkpoint conditionally")?;
                    *state_version.borrow_mut() = Some(saved.into());
                } else {
                    rt.block_on(api.put(&path, bytes.into()))?;
                }
                Ok(())
            }
        }
    }
    pub fn field_changes(
        &self,
        resource: &str,
        label: &str,
        desired: &serde_json::Map<String, Value>,
        live: &Value,
    ) -> serde_json::Map<String, Value> {
        let previous = self.data.managed_fields.get(resource);
        if previous == Some(desired) && desired.iter().all(|(key, value)| live[key] == *value) {
            println!("skip {label}: managed fields unchanged");
            return serde_json::Map::new();
        }
        desired
            .iter()
            .filter_map(|(key, value)| {
                if live[key] == *value {
                    return None;
                }
                let reason = if previous.and_then(|fields| fields.get(key)) == Some(value) {
                    " (live drift)"
                } else {
                    ""
                };
                println!("update {label}.{key}: {} -> {value}{reason}", live[key]);
                Some((key.clone(), value.clone()))
            })
            .collect()
    }

    pub fn record_fields(
        &mut self,
        resource: String,
        fields: serde_json::Map<String, Value>,
    ) -> Result<()> {
        if fields.is_empty() {
            if self.data.managed_fields.remove(&resource).is_none() {
                return Ok(());
            }
        } else if self.data.managed_fields.get(&resource) == Some(&fields) {
            return Ok(());
        } else {
            self.data.managed_fields.insert(resource, fields);
        }
        self.save()
    }

    pub fn save(&self) -> Result<()> {
        self.put("state.json", serde_json::to_vec_pretty(&self.data)?)
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        if let Storage::Cloud {
            api,
            rt,
            prefix,
            lock_etag: Some(etag),
            ..
        } = self
        {
            // object_store::delete lacks If-Match. Sign only this DELETE and
            // never include the signed URL in an error message.
            let release = || -> Result<()> {
                let url = rt.block_on(api.signed_url(
                    reqwest::Method::DELETE,
                    &Key::from(format!("{prefix}/lock")),
                    std::time::Duration::from_secs(60),
                ))?;
                let response = reqwest::blocking::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(30))
                    .build()?
                    .delete(url)
                    .header(reqwest::header::IF_MATCH, etag.as_str())
                    .send()
                    .map_err(reqwest::Error::without_url)?;
                ensure!(
                    response.status().is_success(),
                    "conditional delete returned {}",
                    response.status()
                );
                Ok(())
            };
            if let Err(e) = release() {
                eprintln!("S3 lock release failed: {e}");
            }
        }
    }
}
