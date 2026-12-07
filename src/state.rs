use crate::config::{Map, Project};
use anyhow::{Context, Result, ensure};
use object_store::{ObjectStore, PutMode, aws::AmazonS3Builder, path::Path as Key};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tokio::runtime::Runtime;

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
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub place_id: String,
    pub sha256: String,
    pub extension: String,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Release {
    pub id: String,
    pub artifacts: Map<Artifact>,
    pub versions: Map<String>,
    pub operations: Map<String>,
    pub restart: bool,
    pub restart_started: bool,
    pub rollback_of: Option<String>,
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
    pub releases: Vec<Release>,
    pub active: Option<Release>,
    pub generated_version: Option<String>,
    pub generated_commit: Option<String>,
    pub needs_codegen: bool,
}
enum Storage {
    Local {
        dir: PathBuf,
        _lock: File,
    },
    Cloud {
        api: Box<dyn ObjectStore>,
        rt: Runtime,
        prefix: String,
        locked: bool,
    },
}
pub struct Store {
    backend: Storage,
    pub data: State,
}
impl Store {
    pub fn open(p: &Project) -> Result<Self> {
        let ns = format!("universes/{}", p.universe());
        let backend = if let Some(bucket) = &p.state.bucket {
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
            let lock = Key::parse(format!("{prefix}/lock"))?;
            let token = uuid::Uuid::new_v4().to_string();
            rt.block_on(api.put_opts(&lock, token.into_bytes().into(), PutMode::Create.into()))
                .context("acquiring exclusive S3 state lock; for an abandoned lock see README")?;
            Storage::Cloud {
                api,
                rt,
                prefix,
                locked: true,
            }
        } else {
            let dir = p.root.join(".rivet").join(ns);
            fs::create_dir_all(&dir)?;
            let lock = File::options()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(dir.join("lock"))?;
            lock.try_lock()
                .context("another Rivet process owns this universe lock")?;
            Storage::Local { dir, _lock: lock }
        };
        let mut store = Self {
            backend,
            data: State::default(),
        };
        store.data = match store.get("state.json")? {
            Some(bytes) => {
                let s: State = serde_json::from_slice(&bytes)?;
                ensure!(
                    s.schema == 1 && s.universe == p.universe(),
                    "state schema or universe mismatch"
                );
                s
            }
            None => State {
                schema: 1,
                universe: p.universe(),
                ..State::default()
            },
        };
        Ok(store)
    }
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match &self.backend {
            Storage::Local { dir, .. } => match fs::read(dir.join(key)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
            Storage::Cloud {
                api, rt, prefix, ..
            } => rt.block_on(async {
                match api.get(&Key::parse(format!("{prefix}/{key}"))?).await {
                    Ok(r) => Ok(Some(r.bytes().await?.to_vec())),
                    Err(object_store::Error::NotFound { .. }) => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }),
        }
    }
    pub fn put(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        match &self.backend {
            Storage::Local { dir, .. } => atomic(&dir.join(key), &bytes),
            Storage::Cloud {
                api, rt, prefix, ..
            } => {
                rt.block_on(api.put(&Key::parse(format!("{prefix}/{key}"))?, bytes.into()))?;
                Ok(())
            }
        }
    }
    pub fn save(&self) -> Result<()> {
        self.put("state.json", serde_json::to_vec_pretty(&self.data)?)
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        if let Storage::Cloud {
            api,
            rt,
            prefix,
            locked: true,
        } = &self.backend
            && let Err(e) = rt.block_on(api.delete(&Key::from(format!("{prefix}/lock"))))
        {
            eprintln!("S3 lock release failed: {e}")
        }
    }
}
