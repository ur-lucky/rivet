use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Method, StatusCode,
    blocking::{
        Client, RequestBuilder, Response,
        multipart::{Form, Part},
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
pub struct Cloud {
    client: Client,
    base: String,
    key: String,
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
impl Cloud {
    pub fn new(env: &str) -> Result<Self> {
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
            std::env::var(format!(
                "RIVET_API_KEY_{}",
                env.to_uppercase().replace('-', "_")
            ))
            .or_else(|_| std::env::var("ROBLOX_API_KEY"))
            .context("set the environment-specific RIVET_API_KEY_<ENV> or ROBLOX_API_KEY")?
        };
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(180))
                .build()?,
            base,
            key,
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
    fn decode(r: Response) -> Result<Value> {
        let status = r.status();
        let url = r.url().path().to_owned();
        let body = r.text()?;
        if !status.is_success() {
            return Err(ApiError {
                status,
                body,
                path: url,
            }
            .into());
        }
        if body.trim().is_empty() {
            Ok(Value::Null)
        } else {
            Ok(serde_json::from_str(&body).with_context(|| format!("invalid JSON from {url}"))?)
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
        let live = self.get(&format!("/cloud/v2/universes/{u}/places/{p}"))?;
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
        ensure!(
            path.strip_prefix("operations/")
                .is_some_and(|id| !id.is_empty()
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))),
            "unexpected operation path {path}"
        );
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
