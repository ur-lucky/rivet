use crate::{
    cloud::{Cloud, image_part},
    config::{Map, Project, SOCIALS, Translation, id, safe_key},
    state::{Store, hash},
};
use anyhow::{Context, Result, ensure};
use reqwest::{Method, blocking::multipart::Form};
use serde_json::{Map as Fields, Value, json};
use std::fs;

pub fn translations(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    kind: &str,
    id: &str,
    items: &Map<Translation>,
    plan: bool,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let base = "/legacy-game-internationalization/v1";
    let game = kind == "games";
    let live = if !game {
        c.get(&format!("{base}/{kind}/{id}/name-description"))?
    } else {
        Value::Null
    };
    for (locale, item) in items {
        ensure!(safe_key(locale), "invalid locale {locale}");
        let key = format!("{kind}/{id}/{locale}");
        for (field, value) in [("name", &item.name), ("description", &item.description)] {
            let Some(value) = value else { continue };
            let cache = format!("{key}/{field}");
            let same = if game {
                let content_type = if field == "name" {
                    "UniverseDisplayNames"
                } else {
                    "UniverseDisplayDescriptions"
                };
                let history=c.json(Method::POST,&format!("{base}/name-description/games/translation-history"),
                    &json!({"contentId":id.parse::<u64>()?,"contentType":content_type,"languageCode":locale,"count":1,"sortOrder":"Desc"}));
                match history {
                    Ok(data) => data["history"][0]["translationText"] == *value,
                    Err(err)
                        if err
                            .downcast_ref::<crate::cloud::ApiError>()
                            .is_some_and(|e| {
                                e.status.as_u16() == 400
                                    && serde_json::from_str::<Value>(&e.body)
                                        .ok()
                                        .and_then(|v| v["errors"][0]["code"].as_u64())
                                        == Some(54)
                            }) =>
                    {
                        false
                    }
                    Err(err) => return Err(err),
                }
            } else {
                live["data"]
                    .as_array()
                    .context("missing translation data")?
                    .iter()
                    .any(|v| v["languageCode"] == *locale && v[field] == *value)
            };
            if same {
                continue;
            }
            println!("update translation {cache}");
            if !plan {
                if game {
                    let ty = if field == "name" {
                        "Name"
                    } else {
                        "Description"
                    };
                    let result = c.json(
                        Method::PATCH,
                        &format!("{base}/name-description/games/{id}"),
                        &json!({"data":[{"languageCode":locale,"updateType":ty,field:value}]}),
                    )?;
                    ensure!(
                        !result["failedOperations"]
                            .as_array()
                            .is_some_and(|failures| !failures.is_empty()),
                        "translation failed: {}",
                        result["failedOperations"]
                    );
                } else {
                    c.json(
                        Method::PATCH,
                        &format!("{base}/{kind}/{id}/{field}/language-codes/{locale}"),
                        &json!({field:value}),
                    )?;
                }
            }
        }
        if let Some(icon) = &item.icon {
            let fp = p.path(icon);
            let digest = hash(&fs::read(&fp)?);
            let cache = format!("{key}/icon");
            if s.data.applied.get(&cache) != Some(&digest) {
                println!("update translated icon {key}");
                if !plan {
                    let url = if game {
                        format!("{base}/game-icon/games/{id}/language-codes/{locale}")
                    } else {
                        format!("{base}/{kind}/{id}/icons/language-codes/{locale}")
                    };
                    c.send(
                        c.request(Method::POST, &url)
                            .multipart(Form::new().part("Files", image_part(&fp)?)),
                    )?;
                    s.data.applied.insert(cache, digest);
                    s.save()?;
                }
            }
        }
    }
    Ok(())
}
pub fn verified_universe(p: &Project, c: &Cloud) -> Result<Value> {
    let u = p.universe();
    let universe = c.universe(&u)?;
    let root_id = id(&p.places[&p.start_place].place_id)?;
    ensure!(
        universe["rootPlace"].as_str() == Some(&format!("universes/{u}/places/{root_id}")),
        "configured startPlace does not match Roblox rootPlace"
    );
    Ok(universe)
}

pub fn sync(p: &Project, s: &mut Store, c: &Cloud, plan: bool, accept_price: bool) -> Result<()> {
    let u = p.universe();
    let url = format!("/cloud/v2/universes/{u}");
    let mut universe = verified_universe(p, c)?;
    if plan {
        println!("visibility (Dashboard): {}", universe["visibility"]);
    }
    if p.listing.genre.is_some() || p.listing.subgenre.is_some() {
        let live = c
            .public("games", &format!("/v1/games?universeIds={u}"))
            .unwrap_or(Value::Null);
        let row = &live["data"][0];
        if p.listing
            .genre
            .as_ref()
            .is_some_and(|v| row["genre_l1"] != *v)
            || p.listing
                .subgenre
                .as_ref()
                .is_some_and(|v| row["genre_l2"] != *v)
        {
            println!(
                "manual genre: {} / {} -> {:?} / {:?}, https://create.roblox.com/dashboard/creations/experiences/{u}",
                row["genre_l1"], row["genre_l2"], p.listing.genre, p.listing.subgenre
            );
        }
    }
    let mut f = Fields::new();
    if let Some(v) = p.settings.voice_chat {
        f.insert("voiceChatEnabled".into(), json!(v));
    }
    if let Some(v) = p.settings.private_server_price {
        f.insert("privateServerPriceRobux".into(), json!(v));
    }
    if let Some(dev) = &p.settings.devices {
        for k in ["desktop", "mobile", "tablet", "console", "vr"] {
            f.insert(format!("{k}Enabled"), json!(dev.contains(k)));
        }
    }
    if let Some(links) = &p.listing.social_links {
        if plan {
            if links.is_empty() {
                println!("socialLinks is empty: clear all experience social links.");
            } else {
                println!("socialLinks manages the full list: remove any unlisted links.");
            }
        }
        for k in SOCIALS {
            let field = format!("{k}SocialLink");
            let desired = json!(links.get(k));
            if desired.is_null() && universe[&field]["uri"].as_str().unwrap_or("").is_empty() {
                universe[&field] = Value::Null;
            }
            f.insert(field, desired);
        }
    }
    let resource = format!("universe/{u}");
    let fields = s.field_changes(&resource, "universe", &f, &universe);
    if !plan && !fields.is_empty() {
        ensure!(
            accept_price
                || !fields.contains_key("privateServerPriceRobux")
                || universe["privateServerPriceRobux"].is_null(),
            "private server price change cancels subscriptions; pass --accept-private-server-price"
        );
        c.patch_fields(&url, &fields)?;
    }
    if !plan {
        s.record_fields(resource, f)?;
    }
    translations(p, s, c, "games", &u, &p.listing.translations, plan)?;
    for (k, place) in &p.places {
        let pid = id(&place.place_id)?;
        let url = format!("/cloud/v2/universes/{u}/places/{pid}");
        let live = c.place(&u, &pid)?;
        ensure!(
            live["path"] == url.trim_start_matches("/cloud/v2/"),
            "unverified place {k}"
        );
        let mut f = Fields::new();
        let root = k == &p.start_place;
        if let Some(v) = (if root { p.listing.name.as_ref() } else { None }).or(place.name.as_ref())
        {
            let prefix = if root {
                p.listing.title_prefix.as_deref().unwrap_or("")
            } else {
                ""
            };
            f.insert(
                "displayName".into(),
                json!(if prefix.is_empty() {
                    v.clone()
                } else {
                    format!("{prefix} {v}")
                }),
            );
        }
        if let Some(v) = (if root {
            p.listing.description.as_ref()
        } else {
            None
        })
        .or(place.description.as_ref())
        {
            f.insert("description".into(), json!(v));
        }
        if let Some(v) = place.server_size.or(p.settings.server_size) {
            f.insert("serverSize".into(), json!(v));
        }
        let resource = format!("place/{pid}");
        let fields = s.field_changes(&resource, k, &f, &live);
        if !plan && !fields.is_empty() {
            c.patch_fields(&url, &fields)?;
        }
        if !plan {
            s.record_fields(resource, f)?;
        }
        crate::media::place(p, s, c, place, &pid, &universe, plan)?;
    }
    if let Some(images) = &p.listing.home_thumbnails {
        crate::media::home(p, s, c, images, plan)?;
    }
    Ok(())
}
