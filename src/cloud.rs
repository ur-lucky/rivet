use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Method, StatusCode,
    blocking::{
        Client, RequestBuilder, Response,
        multipart::{Form, Part},
    },
};
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path, time::Duration};
pub struct Cloud {
    client: Client,
    base: String,
    key: String,
    read_key: Option<String>,
    test_base: bool,
}
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: String,
    path: String,
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Roblox {} at {}: {}",
            self.status,
            self.path,
            self.body.chars().take(900).collect::<String>()
        )
    }
}
impl std::error::Error for ApiError {}
pub fn rejected(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ApiError>().is_some_and(|e| {
        matches!(
            e.status.as_u16(),
            400 | 401 | 403 | 404 | 405 | 413 | 415 | 422 | 429
        )
    })
}
pub fn valid_operation(path: &str) -> bool {
    path.strip_prefix("operations/")
        .is_some_and(crate::config::safe_key)
}

fn api_key(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|key| !key.trim().is_empty())
}

impl Cloud {
    pub fn new() -> Result<Self> {
        let base = std::env::var("RIVET_TEST_API_URL")
            .unwrap_or_else(|_| "https://apis.roblox.com".into());
        let test_base = base != "https://apis.roblox.com";
        if test_base {
            let url = reqwest::Url::parse(&base)?;
            ensure!(
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.username().is_empty()
                    && url.password().is_none(),
                "test API URL must be HTTP loopback"
            );
        }
        let key = if test_base {
            "rivet-local-fixture".into()
        } else {
            api_key("RIVET_API_KEY").context("set RIVET_API_KEY to a Roblox Open Cloud key")?
        };
        let read_key = api_key("RIVET_READ_API_KEY").map(|value| {
            if test_base {
                "rivet-local-read-fixture".into()
            } else {
                value
            }
        });
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(180))
                .build()?,
            base,
            key,
            read_key,
            test_base,
        })
    }
    pub fn request(&self, m: Method, path: &str) -> RequestBuilder {
        self.client
            .request(m, format!("{}{path}", self.base))
            .header("x-api-key", &self.key)
    }
    fn read(&self, r: RequestBuilder) -> Result<Response> {
        for attempt in 0..4 {
            let response = r.try_clone().context("cloning read request")?.send()?;
            if attempt < 3
                && (response.status() == StatusCode::TOO_MANY_REQUESTS
                    || response.status().is_server_error())
            {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .unwrap_or(1 << attempt);
                if delay <= 30 {
                    std::thread::sleep(Duration::from_secs(delay));
                    continue;
                }
            }
            return Ok(response);
        }
        unreachable!()
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        Self::decode(self.read(self.request(Method::GET, path))?)
    }
    pub fn query(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        Self::decode(self.read(self.request(Method::GET, path).query(params))?)
    }
    fn read_universe_resource(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let key = self.read_key.as_ref().unwrap_or(&self.key);
        let request = self
            .client
            .get(format!("{}{path}", self.base))
            .header("x-api-key", key);
        Self::decode(self.read(request.query(params))?)
    }
    pub fn universe(&self, universe: &str) -> Result<Value> {
        self.read_universe_resource(&format!("/cloud/v2/universes/{universe}"), &[])
    }
    pub fn place(&self, universe: &str, place: &str) -> Result<Value> {
        self.read_universe_resource(
            &format!("/cloud/v2/universes/{universe}/places/{place}"),
            &[],
        )
    }
    pub fn place_history(&self, place: &str, params: &[(&str, &str)]) -> Result<Value> {
        self.read_universe_resource(
            &format!("/place-version-history-api/v1/{place}/history"),
            params,
        )
    }
    pub fn place_bytes(&self, place: &str, version: &str) -> Result<Vec<u8>> {
        let path = format!("/asset-delivery-api/v1/assetId/{place}/version/{version}");
        let mut res = self.read(self.request(Method::GET, &path))?;
        for _ in 0..5 {
            let location = if res.status().is_redirection() {
                res.headers()
                    .get(reqwest::header::LOCATION)
                    .context("asset redirect has no location")?
                    .to_str()?
                    .to_owned()
            } else if !res.status().is_success() {
                return Err(anyhow::anyhow!(
                    "asset download for place {place} version {version}: HTTP {}",
                    res.status()
                ));
            } else if res
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|t| t.to_str().ok())
                .is_some_and(|t| t.contains("json"))
            {
                let body: Value = res.json()?;
                body["location"]
                    .as_str()
                    .context("missing asset download location")?
                    .to_owned()
            } else {
                return Ok(res.bytes()?.to_vec());
            };
            let url = reqwest::Url::parse(&location)?;
            let allowed = if self.test_base {
                url.origin() == reqwest::Url::parse(&self.base)?.origin()
            } else {
                url.scheme() == "https"
                    && url
                        .host_str()
                        .is_some_and(|h| h.ends_with(".rbxcdn.com") || h.ends_with(".roblox.com"))
            };
            ensure!(
                allowed && url.username().is_empty() && url.password().is_none(),
                "unexpected asset download location"
            );
            // CDN requests must never carry the Open Cloud key.
            res = self.read(self.client.get(url)).map_err(|_| {
                anyhow::anyhow!("CDN download failed for place {place} version {version}")
            })?;
        }
        bail!("too many asset download redirects")
    }

    pub fn public(&self, domain: &str, path: &str) -> Result<Value> {
        let url = if self.test_base {
            format!("{}/public/{domain}{path}", self.base)
        } else {
            format!("https://{domain}.roblox.com{path}")
        };
        Self::decode(self.read(self.client.get(url))?)
    }
    pub fn send(&self, r: RequestBuilder) -> Result<Value> {
        Self::decode(r.send()?)
    }
    // Blocking multipart streams use a separate producer. If Roblox rejects a request
    // early, that producer can fail before reqwest returns the HTTP response.
    pub fn upload_place(&self, place: &str, form: Form) -> Result<Value> {
        let content_type = format!("multipart/form-data; boundary={}", form.boundary());
        let mut body = Vec::new();
        form.into_reader().read_to_end(&mut body)?;
        self.send(
            self.request(Method::PATCH, &format!("/assets/v1/assets/{place}"))
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body),
        )
    }

    fn decode(r: Response) -> Result<Value> {
        let status = r.status();
        let url = r.url().path().to_owned();
        if !status.is_success() {
            return Err(ApiError {
                status,
                body: r
                    .text()
                    .unwrap_or_else(|_| "response body unavailable".into()),
                path: url,
            }
            .into());
        }
        let body = r
            .text()
            .with_context(|| format!("reading HTTP {status} from {url}"))?;
        if body.trim().is_empty() {
            Ok(Value::Null)
        } else {
            Ok(serde_json::from_str(&body)
                .with_context(|| format!("invalid JSON from {url} (HTTP {status})"))?)
        }
    }
    pub fn json(&self, m: Method, path: &str, value: &Value) -> Result<Value> {
        self.send(self.request(m, path).json(value))
    }
    pub fn patch_fields(&self, path: &str, fields: &serde_json::Map<String, Value>) -> Result<()> {
        let mask = fields.keys().cloned().collect::<Vec<_>>().join(",");
        self.send(
            self.request(Method::PATCH, path)
                .query(&[("updateMask", mask)])
                .json(fields),
        )?;
        Ok(())
    }
    pub fn verify(&self, u: &str, p: &str) -> Result<()> {
        let live = self.place(u, p)?;
        ensure!(
            live["path"].as_str() == Some(format!("universes/{u}/places/{p}").as_str()),
            "place {p} did not verify against universe {u}"
        );
        Ok(())
    }
    pub fn restart(&self, u: &str) -> Result<()> {
        self.json(
            Method::POST,
            &format!("/cloud/v2/universes/{u}:restartServers"),
            &json!({}),
        )?;
        Ok(())
    }
    pub fn operation(&self, path: &str) -> Result<Value> {
        ensure!(valid_operation(path), "unexpected operation path {path}");
        self.get(&format!("/assets/v1/{path}"))
    }
    pub fn asset_form(request: &Value) -> Result<Form> {
        Ok(Form::new().part(
            "request",
            Part::text(request.to_string()).mime_str("application/json")?,
        ))
    }
}
pub fn image_part(path: &Path) -> Result<Part> {
    let name = path
        .file_name()
        .context("missing image filename")?
        .to_string_lossy()
        .into_owned();
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpeg" | "jpg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => bail!("unsupported image {}", path.display()),
    };
    Ok(
        Part::bytes(fs::read(path).with_context(|| format!("reading {}", path.display()))?)
            .file_name(name)
            .mime_str(mime)?,
    )
}
