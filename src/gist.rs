use anyhow::{Context, Result, bail, ensure};
use git2::{
    Cred, Direction, FetchOptions, Oid, PushOptions, RemoteCallbacks, Repository, Signature,
};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{env, path::Path, time::Duration};

fn token() -> Result<String> {
    env::var("RIVET_GIST_TOKEN")
        .context("set RIVET_GIST_TOKEN to a token with access to the state Gist")
}

pub fn init() -> Result<()> {
    let response: Value = Client::builder().timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none()).build()?
        .post("https://api.github.com/gists").bearer_auth(token()?).header("User-Agent", "rivet-rbx")
        .json(&json!({"public":false,"description":"Rivet deployment state","files":{"rivet.txt":{"content":"Rivet deployment state\n"}}}))
        .send()?.error_for_status()?.json()?;
    let id = response["id"]
        .as_str()
        .context("GitHub returned no Gist ID")?;
    println!("state:\n  backend: gist\n  gistId: \"{id}\"");
    Ok(())
}

pub struct Gist {
    repo: Repository,
    _temp: tempfile::TempDir,
    branch: String,
    url: String,
    credential: String,
    lock: String,
    state: String,
    owner: String,
    locked: bool,
}

fn callbacks(token: &str) -> RemoteCallbacks<'_> {
    let mut cb = RemoteCallbacks::new();
    cb.credentials(move |_, _, _| Cred::userpass_plaintext("x-access-token", token));
    cb
}

enum Edit<'a> {
    Acquire,
    Save(&'a [u8]),
    Release,
}

impl Gist {
    pub fn open(id: Option<&str>, universe: &str, lock: bool) -> Result<Self> {
        let mut gist = Self::connect(id, universe)?;
        if lock {
            gist.edit(Edit::Acquire)?;
            gist.locked = true;
        }
        Ok(gist)
    }
    pub fn unlock(id: Option<&str>, universe: &str, owner: &str) -> Result<()> {
        let mut gist = Self::connect(id, universe)?;
        gist.owner = uuid::Uuid::parse_str(owner)?.to_string();
        gist.edit(Edit::Release)
    }
    fn connect(id: Option<&str>, universe: &str) -> Result<Self> {
        let id = id
            .map(str::to_owned)
            .or_else(|| env::var("RIVET_GIST_ID").ok())
            .context("supply state.gistId or RIVET_GIST_ID")?;
        ensure!(
            !id.is_empty() && id.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid Gist ID"
        );
        let (url, credential) = if let Ok(path) = env::var("RIVET_TEST_GIST_REMOTE") {
            let mock = reqwest::Url::parse(&env::var("RIVET_TEST_API_URL")?)?;
            ensure!(
                mock.scheme() == "http"
                    && mock.host_str() == Some("127.0.0.1")
                    && Path::new(&path).is_absolute(),
                "test Gist must be a local repository with a loopback API"
            );
            (
                std::fs::canonicalize(path)?.to_string_lossy().into_owned(),
                String::new(),
            )
        } else {
            (format!("https://gist.github.com/{id}.git"), token()?)
        };
        let temp = tempfile::tempdir()?;
        let repo = Repository::init_bare(temp.path())?;
        let branch = {
            let mut remote = repo.remote_anonymous(&url)?;
            let connection =
                remote.connect_auth(Direction::Fetch, Some(callbacks(&credential)), None)?;
            let name = connection.default_branch()?;
            name.as_str().context("invalid Gist branch")?.to_owned()
        };
        ensure!(
            branch.starts_with("refs/heads/"),
            "Gist has no default branch"
        );
        Ok(Self {
            repo,
            _temp: temp,
            url,
            credential,
            branch,
            lock: format!("lock-{universe}.txt"),
            state: format!("state-{universe}.json"),
            owner: uuid::Uuid::new_v4().to_string(),
            locked: false,
        })
    }

    fn fetch(&self) -> Result<Oid> {
        let mut remote = self.repo.remote_anonymous(&self.url)?;
        let mut options = FetchOptions::new();
        options.remote_callbacks(callbacks(&self.credential));
        remote.fetch(
            &[format!("+{}:refs/rivet/base", self.branch)],
            Some(&mut options),
            None,
        )?;
        Ok(self.repo.refname_to_id("refs/rivet/base")?)
    }

    fn blob(&self, tree: &git2::Tree<'_>, name: &str) -> Result<Option<Vec<u8>>> {
        tree.get_name(name)
            .map(|entry| Ok(self.repo.find_blob(entry.id())?.content().to_vec()))
            .transpose()
    }
    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        let tree = self.repo.find_commit(self.fetch()?)?.tree()?;
        ensure!(
            !self.locked || self.blob(&tree, &self.lock)?.as_deref() == Some(self.owner.as_bytes()),
            "Gist lock ownership changed"
        );
        self.blob(&tree, &self.state)
    }
    pub fn save(&self, bytes: &[u8]) -> Result<()> {
        self.edit(Edit::Save(bytes))
    }

    fn edit(&self, action: Edit<'_>) -> Result<()> {
        for _ in 0..8 {
            let head = self.fetch()?;
            let parent = self.repo.find_commit(head)?;
            let tree = parent.tree()?;
            let owner = self.blob(&tree, &self.lock)?;
            let mut next = self.repo.treebuilder(Some(&tree))?;
            let message = match action {
                Edit::Acquire => {
                    ensure!(
                        owner.is_none(),
                        "Gist is locked ({}) by {}; verify that runner has stopped before removing its lock",
                        self.lock,
                        String::from_utf8_lossy(owner.as_deref().unwrap_or_default())
                    );
                    next.insert(
                        &*self.lock,
                        self.repo.blob(self.owner.as_bytes())?,
                        0o100644,
                    )?;
                    "Lock universe"
                }
                _ => {
                    ensure!(
                        owner.as_deref() == Some(self.owner.as_bytes()),
                        "Gist lock ownership changed"
                    );
                    if let Edit::Save(bytes) = action {
                        next.insert(&*self.state, self.repo.blob(bytes)?, 0o100644)?;
                        "Checkpoint universe"
                    } else {
                        next.remove(&*self.lock)?;
                        "Unlock universe"
                    }
                }
            };
            let sig = Signature::now("Rivet", "rivet@localhost")?;
            let id = self.repo.commit(
                None,
                &sig,
                &sig,
                message,
                &self.repo.find_tree(next.write()?)?,
                &[&parent],
            )?;
            self.repo
                .reference("refs/rivet/proposed", id, true, message)?;
            let mut remote = self.repo.remote_anonymous(&self.url)?;
            let mut cb = callbacks(&self.credential);
            cb.push_update_reference(|_, error| match error {
                Some(msg) => Err(git2::Error::from_str(msg)),
                None => Ok(()),
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(cb);
            // A non-forced push cannot replace commits made after our fetch.
            let pushed = remote.push(
                &[format!("refs/rivet/proposed:{}", self.branch)],
                Some(&mut options),
            );
            if pushed.is_ok() {
                return Ok(());
            }
            let observed = self.fetch()?;
            if observed == id || self.repo.graph_descendant_of(observed, id)? {
                return Ok(());
            }
            if observed == head {
                return Err(pushed.unwrap_err()).context("pushing Gist checkpoint");
            }
        }
        bail!("Gist changed repeatedly; retry the operation")
    }
}
impl Drop for Gist {
    fn drop(&mut self) {
        if self.locked
            && let Err(e) = self.edit(Edit::Release)
        {
            eprintln!("Gist lock release failed: {e:#}");
        }
    }
}
