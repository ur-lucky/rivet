use crate::{
    cloud::{Cloud, image_part},
    config::{HomeImage, Place, Project, id},
    state::{Store, hash},
};
use anyhow::{Context, Result, ensure};
use reqwest::{
    Method,
    blocking::{RequestBuilder, multipart::Form},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs};

fn retryable_image_error(error: &Value) -> bool {
    // Roblox operations use google.rpc.Status (numeric code or symbolic status).
    let transient = |value: &Value| {
        matches!(
            value.as_u64(),
            Some(4 | 8 | 10 | 13 | 14 | 429 | 500 | 502 | 503 | 504)
        ) || matches!(
            value.as_str(),
            Some(
                "DEADLINE_EXCEEDED" | "RESOURCE_EXHAUSTED" | "ABORTED" | "INTERNAL" | "UNAVAILABLE"
            )
        )
    };
    transient(&error["code"]) || transient(&error["status"])
}

fn submit_artwork(
    s: &mut Store,
    c: &Cloud,
    key: &str,
    file: &str,
    request: RequestBuilder,
) -> Result<Value> {
    s.data
        .media
        .insert(key.to_owned(), json!({"submitting":true,"file":file}));
    s.save()?;
    match c.send(request) {
        Err(e) if crate::cloud::rejected(&e) => {
            s.data.media.remove(key);
            s.save()?;
            Err(e)
        }
        other => {
            other.with_context(|| format!("uploading {file}; inspect {key} with rivet recover"))
        }
    }
}

fn deferred(entry: &Value, key: &str, file: &str) -> bool {
    if entry["submitting"] == true {
        println!("defer artwork {file}: submission outcome unknown for {key}; run rivet recover");
        return true;
    }
    false
}

fn image_asset(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    file: &str,
    owner: &Value,
    plan: bool,
) -> Result<Option<String>> {
    let path = p.path(file);
    let bytes = fs::read(&path).with_context(|| format!("reading {file}"))?;
    let key = format!("image/{}", hash(&bytes));
    let mut entry = s.data.media.get(&key).cloned().unwrap_or(Value::Null);
    if let Some(asset) = entry["approved"].as_str() {
        return Ok(Some(asset.into()));
    }
    if deferred(&entry, &key, file) {
        return Ok(None);
    }
    let failed = &entry["failed"];
    if !failed.is_null()
        && (!retryable_image_error(failed) || s.failed_images_this_run.contains(&key))
    {
        println!("defer artwork {file}: {failed}");
        return Ok(None);
    }
    if entry.is_null() || !failed.is_null() {
        println!("upload image {file}");
        if plan {
            return Ok(None);
        }
        let creator = if let Some(g) = owner["group"].as_str().filter(|s| !s.is_empty()) {
            json!({"groupId":g.trim_start_matches("groups/")})
        } else {
            json!({"userId":owner["user"].as_str().context("universe owner missing")?.trim_start_matches("users/")})
        };
        let form=Cloud::asset_form(&json!({"assetType":"Image","displayName":path.file_stem().unwrap_or_default().to_string_lossy(),"description":"","creationContext":{"creator":creator,"assetPrivacy":"OpenUse"}}))?.part("fileContent",image_part(&path)?);
        let result = submit_artwork(
            s,
            c,
            &key,
            file,
            c.request(Method::POST, "/assets/v1/assets").multipart(form),
        )?;
        let operation = result["path"]
            .as_str()
            .filter(|op| crate::cloud::valid_operation(op))
            .context("image upload returned no usable operation ID; run rivet recover")?;
        entry = json!({"op":operation});
        s.data.media.insert(key.clone(), entry.clone());
        s.save()?;
    }
    let asset = if let Some(asset) = entry["asset"].as_str() {
        c.get(&format!("/assets/v1/assets/{asset}"))?
    } else {
        let op = c.operation(entry["op"].as_str().context("missing upload operation")?)?;
        if !op["error"].is_null() {
            println!("artwork {file} failed: {}", op["error"]);
            if !plan {
                s.failed_images_this_run.insert(key.clone());
                s.data.media.insert(key, json!({"failed":op["error"]}));
                s.save()?;
            }
            return Ok(None);
        }
        if op["done"] != true {
            return Ok(None);
        }
        op["response"].clone()
    };
    let asset_id = id(&asset["assetId"])?;
    let moderation = asset["moderationResult"]["moderationState"]
        .as_str()
        .unwrap_or("unknown");
    let approved = matches!(
        moderation.to_ascii_lowercase().as_str(),
        "approved" | "moderation_state_approved"
    );
    if !plan {
        entry["asset"] = json!(asset_id);
        if approved {
            entry["approved"] = json!(asset_id)
        }
        s.data.media.insert(key, entry);
        s.save()?;
    }
    if !approved {
        println!("defer artwork {file}: {moderation}");
    }
    Ok(approved.then_some(asset_id))
}
pub fn place(
    p: &Project,
    s: &mut Store,
    c: &Cloud,
    v: &Place,
    pid: &str,
    owner: &Value,
    plan: bool,
) -> Result<()> {
    if v.icon.is_none() && v.gallery.is_none() {
        return Ok(());
    }
    let path = format!("/assets/v1/assets/{pid}");
    let live = c.get(&format!("{path}?readMask=icon,previews"))?;
    let mut fields = serde_json::Map::new();
    if let Some(file) = &v.icon
        && let Some(i) = image_asset(p, s, c, file, owner, plan)?
    {
        fields.insert("icon".into(), json!(format!("assets/{i}")));
    }
    if let Some(items) = &v.gallery {
        let mut gallery = vec![];
        let mut ready = true;
        for item in items {
            if let Some(i) = image_asset(p, s, c, &item.file, owner, plan)? {
                let mut preview = json!({"asset":format!("assets/{i}")});
                if let Some(alt) = &item.alt_text {
                    preview["altText"] = json!(alt);
                }
                gallery.push(preview);
            } else {
                ready = false;
            }
        }
        if ready {
            fields.insert("previews".into(), json!(gallery));
        } else {
            println!("defer gallery {pid} until all images are ready");
        }
    }
    fields.retain(|k, val| live[k] != *val);
    if !fields.is_empty() {
        let mask = fields.keys().cloned().collect::<Vec<_>>().join(",");
        println!("update place {pid} media {mask}");
        if !plan {
            fields.insert("assetId".into(), json!(pid));
            c.send(
                c.request(Method::PATCH, &path)
                    .query(&[("updateMask", mask)])
                    .multipart(Cloud::asset_form(&Value::Object(fields))?),
            )?;
        }
    }
    Ok(())
}
fn home_thumbnails(c: &Cloud, base: &str) -> Result<Vec<Value>> {
    let mut thumbnails = vec![];
    let mut cursor = String::new();
    let mut seen = BTreeSet::new();
    loop {
        let page = c.send(
            c.request(Method::GET, &format!("{base}/thumbnails"))
                .query(&[("cursor", &cursor)]),
        )?;
        thumbnails.extend(
            page["homepageThumbnails"]
                .as_array()
                .context("missing Home thumbnails")?
                .iter()
                .cloned(),
        );
        let Some(next) = page["nextCursor"].as_str().filter(|v| !v.is_empty()) else {
            break;
        };
        ensure!(seen.insert(next.to_owned()), "repeated Home cursor");
        cursor = next.into();
    }
    Ok(thumbnails)
}

pub fn recover_artwork(p: &Project, c: &Cloud, key: &str, remote: &str) -> Result<Value> {
    if key.starts_with("image/") {
        let asset_id = id(&json!(remote))?;
        let asset = c.get(&format!("/assets/v1/assets/{asset_id}"))?;
        ensure!(
            id(&asset["assetId"])? == asset_id && asset["assetType"] == "Image",
            "expected a Roblox image asset with ID {asset_id}"
        );
        return Ok(json!({"asset":asset_id}));
    }
    ensure!(key.starts_with("home/"), "unknown artwork checkpoint {key}");
    let base = format!(
        "/thumbnail-personalization-api/v1/universes/{}",
        p.universe()
    );
    ensure!(
        home_thumbnails(c, &base)?.iter().any(
            |row| row["homepageThumbnailId"] == remote && row["moderationStatus"] == "Approved"
        ),
        "no approved Home thumbnail {remote} in this universe"
    );
    Ok(json!({"id":remote}))
}

pub fn home(p: &Project, s: &mut Store, c: &Cloud, images: &[HomeImage], plan: bool) -> Result<()> {
    ensure!(
        images.len() <= 5,
        "Home supports up to five active thumbnails"
    );
    let base = format!(
        "/thumbnail-personalization-api/v1/universes/{}",
        p.universe()
    );
    let thumbnails = home_thumbnails(c, &base)?;
    let mut desired = BTreeSet::new();
    for image in images {
        match image {
            HomeImage::Video { video } => {
                let aid = id(video)?;
                let item = thumbnails
                    .iter()
                    .find(|t| id(&t["assetId"]).ok().as_ref() == Some(&aid))
                    .context("approved video missing from Home thumbnails")?;
                if item["moderationStatus"] != "Approved" {
                    println!("defer Home video {aid}: {}", item["moderationStatus"]);
                    continue;
                }
                desired.insert(
                    item["homepageThumbnailId"]
                        .as_str()
                        .context("missing homepageThumbnailId")?
                        .to_owned(),
                );
            }
            HomeImage::File { file } => {
                let path = p.path(file);
                let key = format!("home/{}", hash(&fs::read(&path)?));
                let entry = s.data.media.get(&key).cloned().unwrap_or(Value::Null);
                if let Some(hid) = entry["id"].as_str() {
                    desired.insert(hid.into());
                    continue;
                }
                if deferred(&entry, &key, file) {
                    continue;
                }
                let op = if let Some(op) = entry["op"].as_str() {
                    op.into()
                } else {
                    println!("upload Home image {file}");
                    if plan {
                        continue;
                    }
                    let r = submit_artwork(
                        s,
                        c,
                        &key,
                        file,
                        c.request(Method::POST, &format!("{base}/thumbnails/uploads"))
                            .multipart(Form::new().part("files", image_part(&path)?)),
                    )?;
                    let op = r["fileToOperationIdDict"]
                        .as_object()
                        .filter(|entries| entries.len() == 1)
                        .and_then(|m| m.values().next())
                        .and_then(Value::as_str)
                        .filter(|op| !op.trim().is_empty())
                        .context("Home upload returned no usable operation ID; run rivet recover")?
                        .to_owned();
                    s.data.media.insert(key.clone(), json!({"op":op}));
                    s.save()?;
                    op
                };
                let status = c.send(
                    c.request(Method::GET, &format!("{base}/thumbnails/uploads/status"))
                        .query(&[("operationIds", &op)]),
                )?;
                let data = &status["uploadThumbnailStatusDict"][&op];
                let hid = data["homepageThumbnailId"].as_str();
                let approved = data["moderationStatus"] == "Approved"
                    || hid.is_some_and(|h| {
                        thumbnails.iter().any(|t| {
                            t["homepageThumbnailId"] == h && t["moderationStatus"] == "Approved"
                        })
                    });
                if let Some(h) = hid.filter(|_| approved) {
                    desired.insert(h.into());
                    if !plan {
                        s.data.media.insert(key, json!({"id":h}));
                        s.save()?;
                    }
                }
            }
        }
    }
    if desired.len() != images.len() {
        println!("defer Home active set until all candidates are approved and distinct");
        return Ok(());
    }
    let cfg = c.get(&format!("{base}/personalization?status=Active"))?;
    let active = cfg["personalizedConfigs"]
        .as_array()
        .context("missing personalizedConfigs")?
        .first();
    let current: BTreeSet<String> = active
        .and_then(|v| v["thumbnails"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v["homepageThumbnailId"].as_str().map(str::to_owned))
        .collect();
    if current != desired {
        println!("update Home thumbnails: {current:?} -> {desired:?}");
        if !plan {
            let mut data = json!({"homepageThumbnailIds":desired});
            let action = if let Some(a) = active {
                data["id"] = a["id"].clone();
                "update"
            } else {
                "create"
            };
            c.json(
                Method::POST,
                &format!("{base}/personalization/{action}"),
                &data,
            )?;
        }
    }
    Ok(())
}
