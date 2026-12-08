use anyhow::{Context, Result, bail, ensure};
use mlua::{Lua, LuaSerdeExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

pub type Map<T> = BTreeMap<String, T>;
pub fn id(value: &Value) -> Result<String> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => bail!("expected a Roblox ID"),
    };
    let n: u64 = text.parse().context("invalid Roblox ID")?;
    ensure!(n > 0 && n.to_string() == text, "invalid Roblox ID {text}");
    Ok(text)
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Catalog {
    pub name: String,
    pub description: Option<String>,
    pub price: Option<u64>,
    pub enabled: Option<bool>,
    pub managed_pricing: Option<bool>,
    pub trials: Option<bool>,
    pub icon: Option<String>,
    pub moved_from: Option<String>,
    pub translations: Map<Translation>,
}
#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Translation {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Place {
    pub place_id: Value,
    pub file: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub server_size: Option<u32>,
    pub icon: Option<String>,
    pub gallery: Option<Vec<Preview>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Preview {
    pub file: String,
    pub alt_text: Option<String>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum HomeImage {
    File {
        file: String,
    },
    Video {
        #[serde(rename = "videoAssetId")]
        video: Value,
    },
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Listing {
    pub name: Option<String>,
    pub description: Option<String>,
    pub title_prefix: Option<String>,
    pub genre: Option<String>,
    pub subgenre: Option<String>,
    pub social_links: Option<Map<Link>>,
    pub translations: Map<Translation>,
    pub home_thumbnails: Option<Vec<HomeImage>>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub title: String,
    pub uri: String,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    pub devices: Option<BTreeSet<String>>,
    pub voice_chat: Option<bool>,
    pub private_server_price: Option<u64>,
    pub server_size: Option<u32>,
    pub restart_after_publish: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Codegen {
    pub path: String,
}
impl Default for Codegen {
    fn default() -> Self {
        Self {
            path: "src/shared/deployment.luau".into(),
        }
    }
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Backend {
    pub backend: Option<BackendKind>,
    pub gist_id: Option<String>,
    pub bucket: Option<String>,
    pub prefix: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Backup {
    pub before_publish: bool,
    pub directory: String,
}
impl Default for Backup {
    fn default() -> Self {
        Self {
            before_publish: false,
            directory: "dist/rivet-backups".into(),
        }
    }
}
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Local,
    S3,
    Gist,
}

impl Backend {
    pub fn kind(&self) -> BackendKind {
        self.backend.unwrap_or(if self.bucket.is_some() {
            BackendKind::S3
        } else {
            BackendKind::Local
        })
    }
    fn validate(&self) -> Result<()> {
        let s3_fields = self.bucket.is_some()
            || self.region.is_some()
            || self.endpoint.is_some()
            || self.prefix.is_some();
        ensure!(
            !s3_fields || self.kind() == BackendKind::S3,
            "S3 settings require an S3 backend"
        );
        ensure!(
            self.gist_id.is_none() || self.kind() == BackendKind::Gist,
            "gistId requires backend: gist"
        );
        ensure!(
            self.kind() != BackendKind::S3 || self.bucket.as_ref().is_some_and(|b| !b.is_empty()),
            "S3 requires a bucket"
        );
        Ok(())
    }
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Project {
    pub schema_version: u32,
    pub start_place: String,
    pub universe_id: Value,
    pub places: Map<Place>,
    pub codegen: Codegen,
    pub state: Backend,
    pub backup: Backup,
    pub game_passes: Map<Catalog>,
    pub products: Map<Catalog>,
    pub badges: Map<Catalog>,
    pub subscriptions: Map<String>,
    pub listing: Listing,
    pub settings: Settings,
    #[serde(skip)]
    pub root: PathBuf,
    #[serde(skip)]
    pub env: String,
}
pub fn safe_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
pub fn relative(s: &str) -> Result<()> {
    ensure!(
        !s.is_empty()
            && Path::new(s)
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "expected a relative project path: {s}"
    );
    Ok(())
}
impl Project {
    pub fn universe(&self) -> String {
        id(&self.universe_id).expect("validated universe")
    }
    pub fn path(&self, s: &str) -> PathBuf {
        self.root.join(s.replace("{env}", &self.env))
    }
    pub fn load(path: Option<&Path>, env: &str) -> Result<Self> {
        ensure!(safe_key(env), "invalid environment name");
        let path = match path {
            Some(p) => p.to_owned(),
            None => {
                let options: Vec<_> = ["yaml", "yml", "toml", "json", "luau"]
                    .iter()
                    .map(|ext| PathBuf::from(format!("rivet.{ext}")))
                    .filter(|p| p.is_file())
                    .collect();
                ensure!(
                    options.len() == 1,
                    "expected one rivet config in this directory, or use --config"
                );
                options[0].clone()
            }
        };
        let path = path.canonicalize()?;
        let root = path.parent().context("config directory")?;
        let mut v = read_tree(&path, &mut BTreeSet::new())?;
        let envs = v
            .as_object_mut()
            .context("expected config object")?
            .remove("environments")
            .context("missing environments")?;
        let overlay = envs
            .get(env)
            .with_context(|| format!("unknown environment {env}"))?;
        merge(&mut v, overlay.clone(), false, "")?;
        let mut p: Self = serde_json::from_value(v).context("invalid Rivet configuration")?;
        p.root = root.to_owned();
        p.env = env.into();
        ensure!(p.schema_version == 1, "expected schemaVersion 1");
        id(&p.universe_id)?;
        ensure!(p.places.contains_key(&p.start_place), "unknown startPlace");
        let mut places = BTreeSet::new();
        for (k, p) in &p.places {
            ensure!(
                safe_key(k) && places.insert(id(&p.place_id)?),
                "invalid or duplicate place binding {k}"
            );
        }
        p.state.validate()?;
        relative(&p.backup.directory)?;
        relative(&p.codegen.path)?;
        for (kind, items) in [
            ("products", &p.products),
            ("gamePasses", &p.game_passes),
            ("badges", &p.badges),
        ] {
            let mut old_keys = BTreeSet::new();
            for (k, v) in items {
                ensure!(
                    safe_key(k) && !v.name.trim().is_empty(),
                    "invalid {kind}.{k} key or name"
                );
                if let Some(old) = &v.moved_from {
                    ensure!(
                        safe_key(old) && !items.contains_key(old) && old_keys.insert(old),
                        "conflicting movedFrom {old}"
                    );
                }
                ensure!(
                    v.trials.is_none() || kind == "gamePasses",
                    "trials applies to gamePasses"
                );
                ensure!(
                    v.enabled.is_none() || kind == "badges",
                    "enabled applies to badges"
                );
                ensure!(
                    kind != "badges" || (v.price.is_none() && v.managed_pricing.is_none()),
                    "invalid badge pricing"
                );
            }
        }
        if let Some(devices) = &p.settings.devices {
            ensure!(devices.iter().all(|d|["desktop","mobile","tablet","console","vr"].contains(&d.as_str())),"unknown device");
        }
        if let Some(links) = &p.listing.social_links {
            ensure!(
                links.keys().all(|k| SOCIALS.contains(&k.as_str())),
                "unknown social platform"
            );
        }
        Ok(p)
    }
}
pub const SOCIALS: [&str; 7] = [
    "facebook",
    "twitter",
    "youtube",
    "twitch",
    "discord",
    "robloxGroup",
    "guilded",
];
fn merge(base: &mut Value, other: Value, strict: bool, path: &str) -> Result<()> {
    if strict
        && [
            "products",
            "gamePasses",
            "badges",
            "subscriptions",
            "places",
        ]
        .iter()
        .any(|k| path.rsplit('.').next() == Some(k))
        && let (Some(a), Some(b)) = (base.as_object(), other.as_object())
    {
        for key in b.keys() {
            ensure!(!a.contains_key(key), "duplicate resource {path}.{key}");
        }
    }
    // An environment can switch storage providers without inheriting another provider's credentials or address.
    let switch_provider = path == ".state"
        && other.get("backend").is_some_and(|kind| {
            let inherited = base.get("backend").and_then(Value::as_str).unwrap_or(
                if base.get("bucket").is_some() {
                    "s3"
                } else {
                    "local"
                },
            );
            kind != inherited
        });
    if !strict && (path.ends_with(".socialLinks") || switch_provider) {
        *base = other;
        return Ok(());
    }
    match (base, other) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                if let Some(orig) = a.get_mut(&k) {
                    merge(orig, v, strict, &format!("{path}.{k}"))?
                } else {
                    a.insert(k, v);
                }
            }
        }
        (a, b) => {
            ensure!(!strict, "duplicate configuration field {path}");
            *a = b;
        }
    }
    Ok(())
}
// Luau uses {} for both an empty array and an empty map. Resolve only schema
// positions that expect arrays, before includes and environment overlays merge.
fn empty_luau_list(field: Option<&mut Value>) {
    if let Some(value) = field
        && value.as_object().is_some_and(|map| map.is_empty())
    {
        *value = Value::Array(Vec::new());
    }
}

fn luau_resource_lists(resources: &mut Value) {
    empty_luau_list(resources.pointer_mut("/settings/devices"));
    empty_luau_list(resources.pointer_mut("/listing/homeThumbnails"));
    if let Some(places) = resources.get_mut("places").and_then(Value::as_object_mut) {
        for place in places.values_mut() {
            empty_luau_list(place.get_mut("gallery"));
        }
    }
}

fn read_tree(path: &Path, seen: &mut BTreeSet<PathBuf>) -> Result<Value> {
    let path = path
        .canonicalize()
        .with_context(|| format!("opening {}", path.display()))?;
    ensure!(
        seen.insert(path.clone()),
        "cyclic or repeated include {}",
        path.display()
    );
    let s = fs::read_to_string(&path)?;
    let mut v: Value = match path.extension().and_then(|x| x.to_str()) {
        Some("yaml" | "yml") => serde_saphyr::from_str(&s)?,
        Some("toml") => serde_json::to_value(toml::from_str::<toml::Value>(&s)?)?,
        Some("json") => serde_json::from_str(&s)?,
        Some("luau") => {
            let lua = Lua::new();
            lua.sandbox(true)?;
            lua.set_memory_limit(32 << 20)?;
            let start = std::time::Instant::now();
            lua.set_interrupt(move |_| {
                if start.elapsed().as_secs() > 3 {
                    Err(mlua::Error::runtime("config execution timed out"))
                } else {
                    Ok(mlua::VmState::Continue)
                }
            });
            let mut value: Value =
                lua.from_value(lua.load(&s).set_name(path.to_string_lossy()).eval()?)?;
            empty_luau_list(value.get_mut("include"));
            luau_resource_lists(&mut value);
            if let Some(envs) = value.get_mut("environments").and_then(Value::as_object_mut) {
                for overlay in envs.values_mut() {
                    luau_resource_lists(overlay);
                }
            }
            value
        }
        _ => bail!("unsupported config format {}", path.display()),
    };
    let object = v.as_object_mut().context("config must be an object")?;
    if let Some(schema) = object.remove("$schema") {
        ensure!(
            schema.is_string(),
            "$schema in {} must be a string",
            path.display()
        );
    }
    let inc = object.remove("include");
    if let Some(inc) = inc {
        for file in serde_json::from_value::<Vec<String>>(inc)? {
            relative(&file)?;
            let child = path.parent().unwrap().join(file);
            let part = read_tree(&child, seen)?;
            merge(&mut v, part, true, "")
                .with_context(|| format!("merging {} into {}", child.display(), path.display()))?;
        }
    }
    Ok(v)
}
const EDITOR_DIR: &str = concat!("rivet-editor/v", env!("CARGO_PKG_VERSION"));
const SCHEMA: &str = include_str!(concat!(
    "../schemas/v",
    env!("CARGO_PKG_VERSION"),
    "/rivet.schema.json"
));
const LUAU_TYPES: &str = include_str!(concat!(
    "../schemas/v",
    env!("CARGO_PKG_VERSION"),
    "/config.luau"
));

fn write_new(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(contents.as_bytes())?;
    temp.persist_noclobber(path)?;
    Ok(())
}

fn install_editor_asset(path: &Path, contents: &str) -> Result<()> {
    match write_new(path, contents) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::read_to_string(path)?.replace("\r\n", "\n") == contents.replace("\r\n", "\n"),
                "existing editor file {} differs from the bundled version",
                path.display()
            );
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Starter {
    schema_version: u32,
    start_place: &'static str,
    environments: Value,
}

pub fn init(
    path: Option<&Path>,
    format: Option<&str>,
    env: &str,
    uni: &str,
    place: &str,
    file: &str,
) -> Result<()> {
    ensure!(safe_key(env), "invalid environment");
    id(&json!(uni))?;
    id(&json!(place))?;
    let extension = path
        .map(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .context("--config needs a yaml, yml, toml, json or luau extension")
        })
        .transpose()?;
    let format = match format.or(extension).unwrap_or("yaml") {
        "yml" => "yaml",
        other => other,
    };
    ensure!(
        extension.is_none_or(|ext| ext == format || (ext == "yml" && format == "yaml")),
        "--format {format} conflicts with --config extension"
    );
    let destination = path
        .map(Path::to_owned)
        .unwrap_or_else(|| PathBuf::from(format!("rivet.{format}")));
    let root = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(
        !destination.try_exists()?,
        "config already exists: {}",
        destination.display()
    );
    let starter = Starter {
        schema_version: 1,
        start_place: "main",
        environments: json!({env:{"universeId":uni,"places":{"main":{"placeId":place,"file":file}}}}),
    };
    let schema_path = format!("./{EDITOR_DIR}/rivet.schema.json");
    let contents = match format {
        "json" => {
            let mut value = serde_json::to_value(&starter)?;
            value["$schema"] = json!(schema_path);
            format!("{}\n", serde_json::to_string_pretty(&value)?)
        }
        "yaml" => format!(
            "# yaml-language-server: $schema={schema_path}\n{}",
            serde_saphyr::to_string(&starter)?
        ),
        "toml" => format!(
            "#:schema {schema_path}\n{}",
            toml::to_string_pretty(&starter)?
        ),
        "luau" => format!(
            "--!strict\ntype Config = typeof(require(\"./{EDITOR_DIR}/config\"))\n\nlocal config: Config = {}\nreturn config\n",
            crate::codegen::luau(&serde_json::to_value(&starter)?)?
        ),
        _ => bail!("choose yaml, toml, json or luau"),
    };
    let dir = root.join(EDITOR_DIR);
    fs::create_dir_all(&dir)?;
    if format == "luau" {
        install_editor_asset(&dir.join("config.luau"), LUAU_TYPES)?;
    } else {
        install_editor_asset(&dir.join("rivet.schema.json"), SCHEMA)?;
    }
    write_new(&destination, &contents)
        .with_context(|| format!("creating {}", destination.display()))?;
    ignore(root, Path::new("src/shared/deployment.luau"))
}
pub fn ignore(root: &Path, file: &Path) -> Result<()> {
    use std::io::{Read, Seek, Write};
    let path = root.join(".gitignore");
    let mut f = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)?;
    f.lock()?;
    f.rewind()?;
    let mut existing = String::new();
    f.read_to_string(&mut existing)?;
    let mut pattern = String::new();
    for component in file.components() {
        if let Component::Normal(name) = component {
            pattern.push('/');
            for ch in name
                .to_str()
                .context("expected a UTF-8 codegen path")?
                .chars()
            {
                ensure!(
                    !matches!(ch, '\n' | '\r'),
                    "codegen path contains a line break"
                );
                if matches!(ch, '\\' | '*' | '?' | '[' | ']' | ' ') {
                    pattern.push('\\');
                }
                pattern.push(ch);
            }
        }
    }
    for entry in ["/.rivet/".to_owned(), pattern] {
        if !existing.lines().any(|l| l == entry) {
            writeln!(f, "\n{entry}")?;
        }
    }
    Ok(())
}
