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
    fn icon_id(self, row: &Value) -> Option<String> {
        let field = match self {
            Self::Pass => "iconAssetId",
            Self::Product => "iconImageAssetId",
            Self::Badge => "iconImageId",
        };
        id(&row[field]).ok()
    }
    fn confirmed_icon(
        self,
        c: &Cloud,
        universe: &str,
        remote: &str,
        response: &Value,
    ) -> Result<String> {
        if let Some(asset) = self.icon_id(response) {
            return Ok(asset);
        }
        let row = if self.badge() {
            badge_by_id(c, universe, remote)?
        } else {
            c.get(&format!("{}/{remote}/creator", self.base(universe)))?
        };
        self.icon_id(&row).with_context(|| {
            format!(
                "Roblox did not confirm the icon ID for {} {remote}",
                self.key()
            )
        })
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
fn badge_by_id(c: &Cloud, universe: &str, remote: &str) -> Result<Value> {
    let badge_id = id(&json!(remote))?;
    let badge = c.public("badges", &format!("/v1/badges/{badge_id}"))?;
    ensure!(
        id(&badge["id"])? == badge_id && id(&badge["awardingUniverse"]["id"])? == universe,
        "badge {remote} does not belong to universe {universe}"
    );
    Ok(badge)
}

pub fn adopt(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    kind: Kind,
    key: &str,
    remote: &str,
) -> Result<()> {
    let item = kind
        .items(p)
        .get(key)
        .with_context(|| format!("declare {}.{key} in config first", kind.key()))?;
    if kind.badge() {
        badge_by_id(c, &p.universe(), remote)?;
    } else {
        let live = list(c, &p.universe(), kind)?;
        ensure!(
            live.iter()
                .any(|v| id(&v[kind.id_field()]).as_deref().ok() == Some(remote)),
            "ID is absent from this universe catalog"
        );
    }
    let bindings = s.data.bindings.entry(kind.key().into()).or_default();
    ensure!(
        !bindings.contains_key(key) && !bindings.values().any(|b| b.id == remote),
        "key or ID is already bound"
    );
    let label = format!("{}.{key}", kind.key());
    if let Some(old) = &item.moved_from {
        let old_label = format!("{}.{old}", kind.key());
        ensure!(
            !bindings.contains_key(old),
            "{old_label} is already bound; provision the rename"
        );
        ensure!(
            !(s.data.pending_creates.contains_key(&label)
                && s.data.pending_creates.contains_key(&old_label)),
            "rename collision between {old_label} and {label}"
        );
        s.data.pending_creates.remove(&old_label);
    }
    bindings.insert(
        key.into(),
        Binding {
            id: remote.into(),
            ..Binding::default()
        },
    );
    s.data.pending_creates.remove(&label);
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
        f.insert("isForSale".into(), json!(!reserve && v.price.is_some()));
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
) -> Result<()> {
    let u = p.universe();
    let mut free_badges = None;
    for kind in [Kind::Pass, Kind::Product, Kind::Badge] {
        let items = kind.items(p);
        if items.is_empty() {
            continue;
        }
        let mut listed = None;
        let key = kind.key();
        for (name, item) in items {
            let label = format!("{key}.{name}");
            if let Some(old) = &item.moved_from {
                let old_label = format!("{key}.{old}");
                if s.data.pending_creates.contains_key(&old_label) {
                    let bindings = s.data.bindings.get(key);
                    ensure!(
                        !s.data.pending_creates.contains_key(&label)
                            && !bindings
                                .is_some_and(|b| b.contains_key(name) || b.contains_key(old)),
                        "rename collision between {old_label} and {label}; resolve the existing bindings and checkpoints"
                    );
                    if plan {
                        bail!(
                            "uncertain create for {old_label}; provision will move the checkpoint to {label} for recovery"
                        );
                    }
                    let original_name = s.data.pending_creates.remove(&old_label).unwrap();
                    s.data.pending_creates.insert(label.clone(), original_name);
                    s.save()?;
                    bail!(
                        "uncertain create moved from {old_label} to {label}; run rivet recover before retrying"
                    );
                }
            }
            let bindings = s.data.bindings.entry(key.into()).or_default();
            if let Some(old) = &item.moved_from
                && bindings.contains_key(old)
            {
                ensure!(
                    !bindings.contains_key(name) && !s.data.pending_creates.contains_key(&label),
                    "rename collision {label}"
                );
                let b = bindings.remove(old).unwrap();
                println!("move {key}.{old} to {label}");
                bindings.insert(name.clone(), b);
                if !plan {
                    s.data.needs_codegen = true;
                    s.save()?;
                }
            }
            let binding = s.data.bindings[key].get(name).cloned();
            if reserve && binding.is_some() {
                continue;
            }
            if (binding.is_none() || !kind.badge()) && listed.is_none() {
                listed = Some(list(c, &u, kind)?);
            }
            let live = listed.as_deref().unwrap_or_default();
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
                        "uncertain create for {label}; run rivet recover to inspect the checkpoint before retrying"
                    );
                    if let Some(found) = live.iter().find(|row| row["name"] == item.name) {
                        println!("adopt {label}: existing ID {}", found[kind.id_field()]);
                        if plan {
                            continue;
                        } else {
                            bail!("review with discover, then adopt {label}")
                        }
                    }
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
                            let universe = c.universe(&u)?;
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
                            icon_asset_id: kind.icon_id(&row),
                            icon_hash,
                        },
                    );
                    s.data.pending_creates.remove(&label);
                    s.data.needs_codegen = true;
                    s.save()?;
                    if item.icon.is_some() && kind.icon_id(&row).is_none() {
                        let asset = kind.confirmed_icon(c, &u, &remote, &row)?;
                        s.data
                            .bindings
                            .get_mut(key)
                            .unwrap()
                            .get_mut(name)
                            .unwrap()
                            .icon_asset_id = Some(asset);
                        s.save()?;
                    }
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
                    let badge;
                    let row = if kind.badge() {
                        badge = badge_by_id(c, &u, &b.id)
                            .with_context(|| format!("checking bound {label} ({})", b.id))?;
                        &badge
                    } else {
                        live.iter()
                            .find(|r| id(&r[kind.id_field()]).ok().as_ref() == Some(&b.id))
                            .with_context(|| {
                                format!("bound {label} ({}) is missing from Roblox", b.id)
                            })?
                    };
                    let resource = format!("{}/{}", kind.key(), b.id);
                    let mut observed = row.clone();
                    observed["price"] = row["priceInformation"]["defaultPriceInRobux"].clone();
                    let changes = s.field_changes(&resource, &label, &target, &observed);
                    let icon_changed = item.icon.is_some()
                        && (icon_hash != b.icon_hash
                            || b.icon_asset_id.is_none()
                            || kind.icon_id(row) != b.icon_asset_id);
                    if icon_changed {
                        println!("update {label}.icon");
                    }
                    if !plan && (!changes.is_empty() || icon_changed) {
                        let response = if kind.badge() {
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
                                )?
                            } else {
                                Value::Null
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
                            )?
                        };
                        if icon_changed {
                            let asset = kind.confirmed_icon(c, &u, &b.id, &response)?;
                            let binding =
                                s.data.bindings.get_mut(key).unwrap().get_mut(name).unwrap();
                            binding.icon_hash = icon_hash;
                            binding.icon_asset_id = Some(asset);
                            s.save()?;
                        }
                    }
                    if !plan {
                        s.record_fields(resource, target)?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_icon_ids_use_each_resources_remote_field() {
        let row = json!({"iconImageAssetId":31, "iconAssetId":"32", "iconImageId":33});
        assert_eq!(Kind::Product.icon_id(&row).as_deref(), Some("31"));
        assert_eq!(Kind::Pass.icon_id(&row).as_deref(), Some("32"));
        assert_eq!(Kind::Badge.icon_id(&row).as_deref(), Some("33"));
    }

    #[test]
    fn price_controls_sale_for_new_and_bound_shop_items() {
        for kind in [Kind::Pass, Kind::Product] {
            for creating in [true, false] {
                let mut item = Catalog::default();
                let off_sale = fields(kind, &item, false, creating);
                assert_eq!(off_sale["isForSale"], false);
                assert!(!off_sale.contains_key("price"));

                item.price = Some(25);
                let on_sale = fields(kind, &item, false, creating);
                assert_eq!(on_sale["isForSale"], true);
                assert_eq!(on_sale["price"], 25);
                assert_eq!(fields(kind, &item, true, creating)["isForSale"], false);
            }
        }
    }
}
