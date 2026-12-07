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
    pub on_sale: Option<bool>,
    pub enabled: Option<bool>,
    pub managed_pricing: Option<bool>,
    pub trials: Option<bool>,
    pub icon: Option<String>,
    pub moved_from: Option<String>,
    pub retired: bool,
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
    pub bucket: Option<String>,
    pub prefix: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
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
                    !v.retired || kind == "products",
                    "retired applies to products"
                );
                ensure!(
                    v.trials.is_none() || kind == "gamePasses",
                    "trials applies to gamePasses"
                );
                ensure!(
                    v.enabled.is_none() || kind == "badges",
                    "enabled applies to badges"
                );
                ensure!(
                    kind != "badges"
                        || (v.price.is_none()
                            && v.on_sale.is_none()
                            && v.managed_pricing.is_none()),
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
    if !strict && path.ends_with(".socialLinks") {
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
            lua.from_value(lua.load(&s).set_name(path.to_string_lossy()).eval()?)?
        }
        _ => bail!("unsupported config format {}", path.display()),
    };
    let inc = v
        .as_object_mut()
        .context("config must be an object")?
        .remove("include");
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
pub fn init(format: &str, env: &str, uni: &str, place: &str, file: &str) -> Result<()> {
    ensure!(safe_key(env), "invalid environment");
    id(&json!(uni))?;
    id(&json!(place))?;
    let v = json!({"schemaVersion":1,"startPlace":"main","places":{"main":{"file":file}},"environments":{env:{"universeId":uni,"places":{"main":{"placeId":place}}}},"codegen":{"path":"src/shared/deployment.luau"}});
    let contents = match format {
        "json" => serde_json::to_string_pretty(&v)?,
        "yaml" => serde_saphyr::to_string(&v)?,
        "toml" => toml::to_string_pretty(&v)?,
        "luau" => format!(
            "{}\nlocal config: Config = {}\nreturn config\n",
            include_str!("config_types.luau"),
            crate::codegen::luau(&v)?
        ),
        _ => bail!("choose yaml, toml, json or luau"),
    };
    use std::io::Write;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(format!("rivet.{format}"))?
        .write_all(contents.as_bytes())?;
    ignore(Path::new("."), "src/shared/deployment.luau")
}
pub fn ignore(root: &Path, file: &str) -> Result<()> {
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
    for entry in [
        "/.rivet/".to_owned(),
        format!("/{}", file.replace('\\', "/").replace("{env}", "*")),
    ] {
        if !existing.lines().any(|l| l == entry) {
            writeln!(f, "\n{entry}")?;
        }
    }
    Ok(())
}
