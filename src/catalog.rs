use crate::{
    cloud::{Cloud, image_part},
    config::{Catalog, Map, Project, id},
    state::{Binding, Store, hash},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, blocking::multipart::Form};
use serde_json::{Map as Fields, Value, json};
use std::{collections::BTreeSet, fs};
#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Kind {
    Pass,
    Product,
    Badge,
}
impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Pass => "gamePasses",
            Self::Product => "products",
            Self::Badge => "badges",
        }
    }
    fn id_field(self) -> &'static str {
        match self {
            Self::Pass => "gamePassId",
            Self::Product => "productId",
            Self::Badge => "id",
        }
    }
    pub fn segment(self) -> &'static str {
        match self {
            Self::Pass => "game-passes",
            Self::Product => "developer-products",
            Self::Badge => "badges",
        }
    }
    pub fn items(self, p: &Project) -> &Map<Catalog> {
        match self {
            Self::Pass => &p.game_passes,
            Self::Product => &p.products,
            Self::Badge => &p.badges,
        }
    }
    fn base(self, u: &str) -> String {
        match self {
            Self::Pass => format!("/game-passes/v1/universes/{u}/game-passes"),
            Self::Product => format!("/developer-products/v2/universes/{u}/developer-products"),
            Self::Badge => format!("/legacy-badges/v1/universes/{u}/badges"),
        }
    }
    fn badge(self) -> bool {
        matches!(self, Self::Badge)
    }
}
pub fn list(c: &Cloud, u: &str, kind: Kind) -> Result<Vec<Value>> {
    let mut out = vec![];
    let mut token = String::new();
    let mut seen = BTreeSet::new();
    loop {
        let page = if kind.badge() {
            let query = reqwest::Url::parse_with_params(
                "https://unused.invalid",
                &[("limit", "100"), ("cursor", &token)],
            )?;
            c.public(
                "badges",
                &format!("/v1/universes/{u}/badges?{}", query.query().unwrap()),
            )?
        } else {
            c.query(
                &format!("{}/creator", kind.base(u)),
                &[("pageSize", "50"), ("pageToken", &token)],
            )?
        };
        let array = match kind {
            Kind::Pass => "gamePasses",
            Kind::Product => "developerProducts",
            Kind::Badge => "data",
        };
        out.extend(
            page[array]
                .as_array()
                .with_context(|| format!("missing {array} in catalog response"))?
                .iter()
                .cloned(),
        );
        token = page[if kind.badge() {
            "nextPageCursor"
        } else {
            "nextPageToken"
        }]
        .as_str()
        .unwrap_or("")
        .into();
        if token.is_empty() {
            break;
        }
        ensure!(seen.insert(token.clone()), "repeated pagination cursor");
    }
    Ok(out)
}
pub fn adopt(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    kind: Kind,
    key: &str,
    remote: &str,
) -> Result<()> {
    ensure!(
        kind.items(p).contains_key(key),
        "declare {}.{key} in config first",
        kind.key()
    );
    let live = list(c, &p.universe(), kind)?;
    ensure!(
        live.iter()
            .any(|v| id(&v[kind.id_field()]).as_deref().ok() == Some(remote)),
        "ID is absent from this universe catalog"
    );
    let bindings = s.data.bindings.entry(kind.key().into()).or_default();
    ensure!(
        !bindings.contains_key(key) && !bindings.values().any(|b| b.id == remote),
        "key or ID is already bound"
    );
    bindings.insert(
        key.into(),
        Binding {
            id: remote.into(),
            ..Binding::default()
        },
    );
    s.data
        .pending_creates
        .remove(&format!("{}.{key}", kind.key()));
    s.data.needs_codegen = true;
    s.save()
}
fn fields(kind: Kind, v: &Catalog, reserve: bool, creating: bool) -> Fields<String, Value> {
    let mut f = Fields::new();
    f.insert("name".into(), json!(v.name));
    if let Some(d) = &v.description {
        f.insert("description".into(), json!(d));
    }
    if kind.badge() {
        if creating || v.enabled.is_some() {
            f.insert(
                "enabled".into(),
                json!(!reserve && v.enabled.unwrap_or(true)),
            );
        }
    } else {
        if creating || v.on_sale.is_some() || v.price.is_some() || v.retired {
            f.insert(
                "isForSale".into(),
                json!(!reserve && !v.retired && v.on_sale.unwrap_or(v.price.is_some())),
            );
        }
        if let Some(x) = v.price {
            f.insert("price".into(), json!(x));
        }
        if let Some(x) = v.managed_pricing {
            f.insert("isManagedPricingEnabled".into(), json!(x));
        }
        if let Some(x) = v.trials {
            f.insert("isTrialEnabled".into(), json!(x && !reserve));
        }
    }
    f
}
fn multipart(fields: &Fields<String, Value>) -> Form {
    fields.iter().fold(Form::new(), |form, (k, v)| {
        form.text(
            k.clone(),
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string()),
        )
    })
}
pub fn sync(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    plan: bool,
    reserve: bool,
    mut budget: u64,
) -> Result<bool> {
    let u = p.universe();
    let mut free_badges = None;
    let mut new_ids = false;
    for kind in [Kind::Pass, Kind::Product, Kind::Badge] {
        let items = kind.items(p);
        if items.is_empty() {
            continue;
        }
        let live = list(c, &u, kind)?;
        let key = kind.key();
        for (name, item) in items {
            let label = format!("{key}.{name}");
            let bindings = s.data.bindings.entry(key.into()).or_default();
            if let Some(old) = &item.moved_from
                && bindings.contains_key(old)
            {
                ensure!(!bindings.contains_key(name), "rename collision {label}");
                let b = bindings.remove(old).unwrap();
                println!("move {key}.{old} to {label}");
                bindings.insert(name.clone(), b);
                new_ids = true;
                if !plan {
                    s.data.needs_codegen = true;
                    s.save()?;
                }
            }
            let binding = s.data.bindings[key].get(name).cloned();
            let target = fields(kind, item, reserve, binding.is_none());
            let icon_hash = item
                .icon
                .as_ref()
                .map(|path| fs::read(p.path(path)).map(|b| hash(&b)))
                .transpose()?;
            match binding {
                None => {
                    ensure!(
                        !s.data.pending_creates.contains_key(&label),
                        "uncertain create for {label}; discover and adopt the ID, or confirm absence with clear-create"
                    );
                    if let Some(found) = live.iter().find(|row| row["name"] == item.name) {
                        println!("adopt {label}: existing ID {}", found[kind.id_field()]);
                        if plan {
                            continue;
                        } else {
                            bail!("review with discover, then adopt {label}")
                        }
                    }
                    ensure!(
                        !item.retired,
                        "adopt existing product before retiring {label}"
                    );
                    let mut form = multipart(&target);
                    let mut cost = 0;
                    if kind.badge() {
                        let free = match free_badges {
                            Some(remaining) => remaining,
                            None => c
                                .public("badges", &format!("/v1/universes/{u}/free-badges-quota"))?
                                .as_u64()
                                .context("invalid free badge quota")?,
                        };
                        free_badges = Some(free.saturating_sub(1));
                        if free == 0 {
                            cost = 100;
                        }
                        println!("create {label} ({cost} Robux)");
                        if !plan {
                            ensure!(budget >= cost, "badge exceeds the remaining --badge-budget");
                            budget -= cost;
                            let universe = c.get(&format!("/cloud/v2/universes/{u}"))?;
                            let mut badge_fields = target.clone();
                            let active = badge_fields.remove("enabled").unwrap();
                            badge_fields.insert("isActive".into(), active);
                            form = multipart(&badge_fields)
                                .text("expectedCost", cost.to_string())
                                .text(
                                    "paymentSourceType",
                                    if universe["group"].as_str().is_some_and(|s| !s.is_empty()) {
                                        "2"
                                    } else {
                                        "1"
                                    },
                                );
                        }
                    } else {
                        println!("create {label}");
                    }
                    if plan {
                        continue;
                    }
                    if let Some(path) = &item.icon {
                        form = form.part(
                            if kind.badge() { "files" } else { "imageFile" },
                            image_part(&p.path(path))?,
                        );
                    }
                    s.data
                        .pending_creates
                        .insert(label.clone(), item.name.clone());
                    s.save()?;
                    let row = match c.send(c.request(Method::POST, &kind.base(&u)).multipart(form))
                    {
                        Ok(row) => row,
                        Err(e) => {
                            if crate::cloud::rejected(&e) {
                                s.data.pending_creates.remove(&label);
                                s.save()?;
                            }
                            return Err(e);
                        }
                    };
                    let remote = id(&row[kind.id_field()])?;
                    s.data.bindings.get_mut(key).unwrap().insert(
                        name.clone(),
                        Binding {
                            id: remote.clone(),
                            icon_hash,
                        },
                    );
                    s.data.pending_creates.remove(&label);
                    s.data.needs_codegen = true;
                    s.save()?;
                    new_ids = true;
                    if !reserve {
                        crate::settings::translations(
                            p,
                            s,
                            c,
                            kind.segment(),
                            &remote,
                            &item.translations,
                            plan,
                        )?;
                    }
                }
                Some(b) => {
                    if reserve {
                        continue;
                    }
                    let row = live
                        .iter()
                        .find(|r| id(&r[kind.id_field()]).ok().as_ref() == Some(&b.id))
                        .with_context(|| {
                            format!("bound {label} ({}) is missing from Roblox", b.id)
                        })?;
                    let mut changes = Fields::new();
                    for (k, v) in target {
                        let prev = if k == "price" {
                            &row["priceInformation"]["defaultPriceInRobux"]
                        } else {
                            &row[&k]
                        };
                        if prev != &v {
                            println!("update {label}.{k}: {prev} -> {v}");
                            changes.insert(k, v);
                        }
                    }
                    let icon_changed = item.icon.is_some() && icon_hash != b.icon_hash;
                    if icon_changed {
                        println!("update {label}.icon");
                    }
                    if !plan && (!changes.is_empty() || icon_changed) {
                        if kind.badge() {
                            if !changes.is_empty() {
                                c.json(
                                    Method::PATCH,
                                    &format!("/legacy-badges/v1/badges/{}", b.id),
                                    &Value::Object(changes),
                                )?;
                            }
                            if icon_changed {
                                c.send(
                                    c.request(
                                        Method::POST,
                                        &format!("/legacy-publish/v1/badges/{}/icon", b.id),
                                    )
                                    .multipart(
                                        Form::new().part(
                                            "files",
                                            image_part(&p.path(item.icon.as_ref().unwrap()))?,
                                        ),
                                    ),
                                )?;
                            }
                        } else {
                            let mut form = multipart(&changes);
                            if icon_changed {
                                form = form.part(
                                    "imageFile",
                                    image_part(&p.path(item.icon.as_ref().unwrap()))?,
                                );
                            }
                            c.send(
                                c.request(Method::PATCH, &format!("{}/{}", kind.base(&u), b.id))
                                    .multipart(form),
                            )?;
                        }
                        if icon_changed {
                            s.data
                                .bindings
                                .get_mut(key)
                                .unwrap()
                                .get_mut(name)
                                .unwrap()
                                .icon_hash = icon_hash;
                            s.save()?;
                        }
                    }
                    crate::settings::translations(
                        p,
                        s,
                        c,
                        kind.segment(),
                        &b.id,
                        &item.translations,
                        plan,
                    )?;
                }
            }
        }
    }
    Ok(new_ids)
}
