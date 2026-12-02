// Images and video in the island's chat: `/gambar <prompt>` and
// `/video <prompt>`.
//
// The chat itself only ever sent text and got text back. Media is a separate
// path: Rust calls an image/video provider, saves the finished file under
// %LOCALAPPDATA%\Coucou\media, and hands the island the file (plus, for an
// image, a data URL so it can be shown at once). A video is never answered in
// one turn: `start_video` creates a job, and the island polls `job_status`
// until the MP4 is downloaded — the chat stays usable while it runs.
//
// Providers, with the honest free/trial label the Settings page shows:
// - Pollinations Classic: the only recurring free one, no key, no card:
//   GET image.pollinations.ai/prompt/{prompt}, 1 image per 45 s per IP.
// - Pollinations (full API): one key for image + video, Quest balance ~$3
//   one-off, then paid. Video is never free-recurring anywhere.
// - Together AI, Stability AI, Replicate, fal.ai, Leonardo.Ai, WaveSpeedAI:
//   trial credits only, each with its own key in the credential store.
//   Leonardo's API needs a payment method on file for its $5 API credit;
//   its 150 free web tokens a day do NOT fund the API.
// - 100MilionSeek stays text-only: it has no image or video model.
// - Kling, Hailuo, Luma, Runway and Pika are web-only on their free tiers,
//   so they are deliberately NOT providers here.
//
// API keys never leave the credential store (see secrets.rs). A key is only
// ever sent to its own provider, over https. No key value is ever logged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use serde::Serialize;
use serde_json::{json, Value};

use crate::i18n::{t, tf};
use crate::{net, secrets};

/// An image or video provider the island can ask for media.
pub struct MediaProvider {
    pub id: &'static str,
    pub name: &'static str,
    /// The honest free/trial note shown in Settings, in English; the page
    /// translates the section around it, the note itself is the provider's
    /// own wording and stays as written.
    pub note: &'static str,
    /// Credential store entry of its API key; None needs no key at all.
    pub key: Option<&'static str>,
    pub image: bool,
    pub video: bool,
}

pub const PROVIDERS: &[MediaProvider] = &[
    MediaProvider {
        id: "pollinations-classic",
        name: "Pollinations (free)",
        note: "Free, no key — 1 image per 45 s",
        key: None,
        image: true,
        video: false,
    },
    MediaProvider {
        id: "pollinations",
        name: "Pollinations",
        note: "Trial — Quest credit about $3, then paid",
        key: Some("pollinations-api-key"),
        image: true,
        video: true,
    },
    MediaProvider {
        id: "together",
        name: "Together AI",
        note: "Trial — $5 signup credit",
        key: Some("together-api-key"),
        image: true,
        video: false,
    },
    MediaProvider {
        id: "stability",
        name: "Stability AI",
        note: "Trial — 25 credits, one-off",
        key: Some("stability-api-key"),
        image: true,
        video: false,
    },
    MediaProvider {
        id: "replicate",
        name: "Replicate",
        note: "Trial — Try for Free, limited runs",
        key: Some("replicate-api-key"),
        image: true,
        video: true,
    },
    MediaProvider {
        id: "fal",
        name: "fal.ai",
        note: "Trial — starter credit, amount unverified",
        key: Some("fal-api-key"),
        image: true,
        video: true,
    },
    MediaProvider {
        id: "leonardo",
        name: "Leonardo.Ai",
        note: "Trial — $5 API credit after card verification; web tokens do not fund the API",
        key: Some("leonardo-api-key"),
        image: true,
        video: false,
    },
    MediaProvider {
        id: "wavespeed",
        name: "WaveSpeedAI",
        note: "Trial — $1 credit, one-off",
        key: Some("wavespeed-api-key"),
        image: true,
        video: false,
    },
];

pub fn provider(id: &str) -> Option<&'static MediaProvider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// A finished image (or a finished video): what the island shows, and where
/// the file lives on this computer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaResult {
    pub kind: String,
    pub provider: String,
    pub prompt: String,
    /// Local path of the saved file, e.g. %LOCALAPPDATA%\Coucou\media\….
    pub file: String,
    /// Images only, when small enough: `data:image/jpeg;base64,…` for the island.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    /// The provider's own URL for the result, when it gave one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

/// A video job: created by `start_video`, polled by `job_status`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaJob {
    pub job_id: String,
    pub provider: String,
    pub kind: String,
    pub prompt: String,
    /// "working" | "done" | "failed".
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a running video job still has to do, kept in memory only.
enum Resume {
    PollinationsJob { job_id: String },
    Replicate { get_url: String },
    Fal { status_url: String, response_url: String },
}

struct JobState {
    provider: String,
    prompt: String,
    resume: Resume,
    status: String,
    file: Option<String>,
    error: Option<String>,
}

static JOBS: std::sync::LazyLock<Mutex<HashMap<String, JobState>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn jobs() -> std::sync::MutexGuard<'static, HashMap<String, JobState>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

// ── Small helpers ─────────────────────────────────────────────────────────────

/// A prompt as one URL path segment: letters, digits and -_.~ stay, the rest
/// is percent-encoded, so a prompt can never smuggle a path or a query in.
fn encode_segment(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    for b in prompt.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The media folder: %LOCALAPPDATA%\Coucou\media on Windows.
fn media_dir() -> Result<PathBuf, String> {
    let dir = crate::settings::local_dir().join("media");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// A file name that carries no user text at all: provider, kind, time, and a
/// counter, so a prompt can never become a path.
fn save_file(provider: &str, kind: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = media_dir()?;
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let mut n = 0;
    loop {
        let name = if n == 0 {
            format!("{provider}-{kind}-{millis}.{ext}")
        } else {
            format!("{provider}-{kind}-{millis}-{n}.{ext}")
        };
        let path = dir.join(name);
        if !path.exists() {
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
            return Ok(path);
        }
        n += 1;
        if n > 1000 {
            return Err(t("Could not save the file."));
        }
    }
}

fn mime_of(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png"
    } else if bytes.len() > 11 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

fn ext_of(bytes: &[u8]) -> &'static str {
    match mime_of(bytes) {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

/// The finished image, saved on disk and, when small enough, as a data URL
/// the island can show at once. Video never gets a data URL: an MP4 is far
/// too big to carry in the chat history.
fn finish_image(provider: &str, prompt: &str, bytes: Vec<u8>, remote_url: Option<String>) -> Result<MediaResult, String> {
    if bytes.is_empty() {
        return Err(t("The provider did not return an image."));
    }
    let ext = ext_of(&bytes);
    let data_url = if bytes.len() <= 4 * 1024 * 1024 {
        Some(format!("data:{};base64,{}", mime_of(&bytes), crate::claude::base64_for(&bytes)))
    } else {
        None
    };
    let path = save_file(provider, "image", ext, &bytes)?;
    Ok(MediaResult {
        kind: "image".into(),
        provider: provider.into(),
        prompt: prompt.into(),
        file: path.to_string_lossy().to_string(),
        data_url,
        remote_url,
    })
}

fn finish_video(provider: &str, prompt: &str, bytes: Vec<u8>) -> Result<MediaResult, String> {
    if bytes.is_empty() {
        return Err(t("The provider did not return a video."));
    }
    let path = save_file(provider, "video", "mp4", &bytes)?;
    Ok(MediaResult {
        kind: "video".into(),
        provider: provider.into(),
        prompt: prompt.into(),
        file: path.to_string_lossy().to_string(),
        data_url: None,
        remote_url: None,
    })
}

/// The provider's own key, or why there is none to use.
fn key_for(p: &MediaProvider) -> Result<Option<String>, String> {
    match p.key {
        None => Ok(None),
        Some(key) => match secrets::get(key) {
            Some(value) if !value.trim().is_empty() => Ok(Some(value)),
            _ => Err(t("No API key — add it in Settings.")),
        },
    }
}

/// The provider's error, in words the user can act on.
fn status_error(status: u16, detail: &str) -> String {
    match status {
        401 | 403 => t("The server refused the key. Check it, then connect again."),
        402 => t("Not enough credits."),
        404 => t("The provider did not return an image."),
        429 => t("Rate limited — wait a little, then try again."),
        _ => format!("{status}: {detail}"),
    }
}

/// GET a URL, following the provider's own auth; the answer's bytes, or the
/// provider's error. `limit` caps the answer so a bad server cannot fill memory.
async fn get_bytes(url: &str, auth: Option<(&str, &str)>, extra: &[(&str, &str)], timeout: Duration, limit: usize) -> Result<(u16, Vec<u8>, Option<String>), String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let mut req = net::client(&parsed, timeout)?.get(parsed);
    if let Some((scheme, key)) = auth {
        req = req.header("Authorization", format!("{scheme} {key}"));
    }
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let response = req.send().await.map_err(|e| tf("Network error: {error}", &[("error", &e.to_string())]))?;
    let status = response.status().as_u16();
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_string);
    let body = net::read_capped(response, limit).await?;
    Ok((status, body, content_type))
}

/// POST JSON, with the provider's own auth; the answer as JSON, or the
/// provider's error.
async fn post_json(url: &str, auth: Option<(&str, &str)>, body: Value, timeout: Duration) -> Result<Value, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let mut req = net::client(&parsed, timeout)?.post(parsed).json(&body);
    if let Some((scheme, key)) = auth {
        req = req.header("Authorization", format!("{scheme} {key}"));
    }
    let response = req.send().await.map_err(|e| tf("Network error: {error}", &[("error", &e.to_string())]))?;
    let status = response.status().as_u16();
    let bytes = net::read_capped(response, net::MAX_BODY).await?;
    if !(200..300).contains(&status) {
        return Err(status_error(status, &net::error_detail(&bytes)));
    }
    serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))
}

/// The first string at any of these JSON paths, e.g. "data.0.url".
fn first_string(json: &Value, paths: &[&str]) -> Option<String> {
    for path in paths {
        let mut cur = json;
        let mut ok = true;
        for part in path.split('.') {
            match cur {
                Value::Object(map) => match map.get(part) {
                    Some(v) => cur = v,
                    None => {
                        ok = false;
                        break;
                    }
                },
                Value::Array(items) => match part.parse::<usize>() {
                    Ok(i) => match items.get(i) {
                        Some(v) => cur = v,
                        None => {
                            ok = false;
                            break;
                        }
                    },
                    Err(_) => {
                        ok = false;
                        break;
                    }
                },
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            if let Some(s) = cur.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// Download a result URL the provider gave, or the provider's error.
async fn download(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let (status, bytes, _) = get_bytes(url, None, &[], Duration::from_secs(120), limit).await?;
    if status == 200 {
        return Ok(bytes);
    }
    Err(status_error(status, &net::error_detail(&bytes)))
}

/// Poll every two seconds until the provider finishes or the deadline.
/// `$body` is a block that awaits one status check and yields
/// `Result<Option<T>, String>`: `Some` when finished, `None` to keep waiting.
macro_rules! poll_loop {
    ($deadline:expr, $body:block) => {{
        loop {
            let step: Result<Option<_>, String> = $body;
            match step {
                Ok(Some(done)) => break Ok(done),
                Ok(None) => {}
                Err(e) => break Err(e),
            }
            if Instant::now() >= $deadline {
                break Err(t("The provider took too long. Try again."));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }};
}

// ── Image generation ──────────────────────────────────────────────────────────

const IMAGE_TIMEOUT: Duration = Duration::from_secs(150);

/// One image from `provider`, saved on disk. The prompt is checked here, so
/// the commands can never send an empty one.
pub async fn generate(provider_id: &str, prompt: &str) -> Result<MediaResult, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(t("Describe the image first."));
    }
    if prompt.chars().count() > 1500 {
        return Err(t("That prompt is too long — keep it under 1500 characters."));
    }
    let p = provider(provider_id).ok_or_else(|| tf("Unknown media provider: {provider}", &[("provider", provider_id)]))?;
    if !p.image {
        return Err(tf("Unknown media provider: {provider}", &[("provider", provider_id)]));
    }
    let key = key_for(p)?;
    match p.id {
        "pollinations-classic" => generate_classic(prompt).await,
        "pollinations" => generate_openai_images("https://gen.pollinations.ai", "flux", key.as_deref(), prompt).await,
        "together" => generate_openai_images("https://api.together.xyz", "black-forest-labs/FLUX.1-schnell", key.as_deref(), prompt).await,
        "stability" => generate_stability(key.as_deref(), prompt).await,
        "replicate" => generate_replicate("black-forest-labs/flux-schnell", key.as_deref(), prompt, false).await,
        "fal" => generate_fal("fal-ai/flux/schnell", key.as_deref(), prompt, false).await,
        "leonardo" => generate_leonardo(key.as_deref(), prompt).await,
        "wavespeed" => generate_wavespeed("wavespeed-ai/flux-2-klein-4b/text-to-image", key.as_deref(), prompt).await,
        _ => Err(tf("Unknown media provider: {provider}", &[("provider", provider_id)])),
    }
}

/// Pollinations Classic: a plain GET, no key. 1 image per 45 s per IP; past
/// that the server answers 402 with a Retry-After.
async fn generate_classic(prompt: &str) -> Result<MediaResult, String> {
    let url = format!("https://image.pollinations.ai/prompt/{}?width=768&height=768&model=flux&nologo=false", encode_segment(prompt));
    let (status, bytes, _) = get_bytes(&url, None, &[], IMAGE_TIMEOUT, net::MAX_BODY).await?;
    if status == 200 {
        return finish_image("pollinations-classic", prompt, bytes, Some(url));
    }
    if status == 402 || status == 429 {
        return Err(t("Rate limited — wait a little, then try again."));
    }
    Err(status_error(status, &net::error_detail(&bytes)))
}

/// An OpenAI-compatible `POST /v1/images/generations`: Pollinations' full API
/// and Together AI. The answer is base64, or a URL to download.
async fn generate_openai_images(base: &str, model: &str, key: Option<&str>, prompt: &str) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = format!("{base}/v1/images/generations");
    let body = json!({
        "model": model,
        "prompt": prompt,
        "response_format": "b64_json",
        "size": "1024x1024",
        "n": 1,
    });
    let json = post_json(&url, Some(("Bearer", key)), body, IMAGE_TIMEOUT).await?;
    if let Some(b64) = first_string(&json, &["data.0.b64_json"]) {
        let bytes = decode_b64(&b64).ok_or_else(|| t("Unexpected API response."))?;
        return finish_image(base_provider(base), prompt, bytes, None);
    }
    if let Some(url) = first_string(&json, &["data.0.url"]) {
        let bytes = download(&url, net::MAX_BODY).await?;
        return finish_image(base_provider(base), prompt, bytes, Some(url));
    }
    Err(t("The provider did not return an image."))
}

fn base_provider(base: &str) -> &'static str {
    if base.contains("together") {
        "together"
    } else {
        "pollinations"
    }
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut n: u32 = 0;
        for (i, b) in chunk.iter().enumerate() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => 64,
                _ => return None,
            } as u32;
            if v == 64 && i < 2 {
                return None;
            }
            n = (n << 6) | v.min(63);
        }
        let pad = chunk.iter().filter(|b| **b == b'=').count();
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// Stability AI, v1 text-to-image: JSON in, base64 artifacts out.
async fn generate_stability(key: Option<&str>, prompt: &str) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = "https://api.stability.ai/v1/generation/stable-diffusion-xl-1024-v1-0/text-to-image";
    let body = json!({
        "text_prompts": [{ "text": prompt }],
        "cfg_scale": 7,
        "height": 1024,
        "width": 1024,
        "samples": 1,
        "steps": 30,
    });
    let json = post_json(url, Some(("Bearer", key)), body, IMAGE_TIMEOUT).await?;
    if let Some(b64) = first_string(&json, &["artifacts.0.base64"]) {
        let bytes = decode_b64(&b64).ok_or_else(|| t("Unexpected API response."))?;
        return finish_image("stability", prompt, bytes, None);
    }
    Err(t("The provider did not return an image."))
}

/// Replicate, by official model name: POST /v1/models/{owner}/{name}/
/// predictions, then poll its `urls.get` until it succeeds.
async fn generate_replicate(model: &str, key: Option<&str>, prompt: &str, video: bool) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = format!("https://api.replicate.com/v1/models/{model}/predictions");
    let input = if video {
        json!({ "prompt": prompt })
    } else {
        json!({ "prompt": prompt, "aspect_ratio": "1:1" })
    };
    let json = post_json(&url, Some(("Token", key)), json!({ "input": input }), Duration::from_secs(30)).await?;
    let get_url = first_string(&json, &["urls.get"]).ok_or_else(|| t("Unexpected API response."))?;
    let deadline = Instant::now() + IMAGE_TIMEOUT;
    let out = poll_loop!(deadline, {
        let (status, bytes, _) = get_bytes(&get_url, Some(("Token", key)), &[], Duration::from_secs(20), net::MAX_BODY).await?;
        if status != 200 {
            Err(status_error(status, &net::error_detail(&bytes)))
        } else {
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            match body.get("status").and_then(Value::as_str) {
                Some("succeeded") => Ok(Some(body)),
                Some("failed") | Some("canceled") => Err(t("The provider could not make it.")),
                _ => Ok(None),
            }
        }
    })?;
    replicate_output(&out, key, prompt, video).await
}

async fn replicate_output(body: &Value, _key: &str, prompt: &str, video: bool) -> Result<MediaResult, String> {
    let output = body.get("output");
    let url = match output {
        Some(Value::String(u)) => Some(u.clone()),
        Some(Value::Array(items)) => items.iter().find_map(|v| v.as_str().map(str::to_string)),
        _ => None,
    };
    let url = url.ok_or_else(|| t("The provider did not return an image."))?;
    let bytes = download(&url, if video { 128 * 1024 * 1024 } else { net::MAX_BODY }).await?;
    if video {
        finish_video("replicate", prompt, bytes)
    } else {
        finish_image("replicate", prompt, bytes, Some(url))
    }
}

/// fal.ai queue API: POST queue.fal.run/{model}, poll its status URL, then
/// fetch the response URL.
async fn generate_fal(model: &str, key: Option<&str>, prompt: &str, video: bool) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = format!("https://queue.fal.run/{model}");
    let body = if video {
        json!({ "prompt": prompt })
    } else {
        json!({ "prompt": prompt, "image_size": "square_hd" })
    };
    let json = post_json(&url, Some(("Key", key)), body, Duration::from_secs(30)).await?;
    let status_url = first_string(&json, &["status_url"]).ok_or_else(|| t("Unexpected API response."))?;
    let response_url = first_string(&json, &["response_url"]).ok_or_else(|| t("Unexpected API response."))?;
    let deadline = Instant::now() + IMAGE_TIMEOUT;
    let _out = poll_loop!(deadline, {
        let (status, bytes, _) = get_bytes(&status_url, Some(("Key", key)), &[], Duration::from_secs(20), net::MAX_BODY).await?;
        if status != 200 {
            Err(status_error(status, &net::error_detail(&bytes)))
        } else {
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            match body.get("status").and_then(Value::as_str) {
                Some("COMPLETED") => Ok(Some(body)),
                Some("FAILED") => Err(t("The provider could not make it.")),
                _ => Ok(None),
            }
        }
    })?;
    let (status, bytes, _) = get_bytes(&response_url, Some(("Key", key)), &[], Duration::from_secs(30), net::MAX_BODY).await?;
    if status != 200 {
        return Err(status_error(status, &net::error_detail(&bytes)));
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
    let url = if video {
        first_string(&body, &["video.url", "video_url"])
    } else {
        first_string(&body, &["images.0.url"])
    };
    let url = url.ok_or_else(|| {
        if video {
            t("The provider did not return a video.")
        } else {
            t("The provider did not return an image.")
        }
    })?;
    let bytes = download(&url, if video { 128 * 1024 * 1024 } else { net::MAX_BODY }).await?;
    if video {
        finish_video("fal", prompt, bytes)
    } else {
        finish_image("fal", prompt, bytes, Some(url))
    }
}

/// Leonardo.Ai: POST generations, poll the generation until COMPLETE.
/// The API's $5 credit needs a payment method on file; the web app's 150
/// free tokens a day do not fund it.
async fn generate_leonardo(key: Option<&str>, prompt: &str) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = "https://cloud.leonardo.ai/api/rest/v1/generations";
    let body = json!({
        "prompt": prompt,
        "modelId": "7b592283-e8a7-4c5a-9ba6-d18c31f258b9",
        "width": 1024,
        "height": 1024,
        "num_images": 1,
    });
    let json = post_json(url, Some(("Bearer", key)), body, Duration::from_secs(30)).await?;
    let id = first_string(&json, &["sdGenerationJob.generationId"]).ok_or_else(|| t("Unexpected API response."))?;
    let get_url = format!("https://cloud.leonardo.ai/api/rest/v1/generations/{id}");
    let deadline = Instant::now() + IMAGE_TIMEOUT;
    let out = poll_loop!(deadline, {
        let (status, bytes, _) = get_bytes(&get_url, Some(("Bearer", key)), &[], Duration::from_secs(20), net::MAX_BODY).await?;
        if status != 200 {
            Err(status_error(status, &net::error_detail(&bytes)))
        } else {
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            let state = first_string(&body, &["generations_by_pk.status"]);
            match state.as_deref() {
                Some("COMPLETE") => Ok(Some(body)),
                Some("FAILED") => Err(t("The provider could not make it.")),
                _ => Ok(None),
            }
        }
    })?;
    let url = first_string(&out, &["generations_by_pk.generated_images.0.url"]).ok_or_else(|| t("The provider did not return an image."))?;
    let bytes = download(&url, net::MAX_BODY).await?;
    finish_image("leonardo", prompt, bytes, Some(url))
}

/// WaveSpeedAI, task API: POST a model endpoint, poll the prediction result.
async fn generate_wavespeed(model: &str, key: Option<&str>, prompt: &str) -> Result<MediaResult, String> {
    let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
    let url = format!("https://api.wavespeed.ai/api/v3/{model}");
    let body = json!({ "prompt": prompt, "width": 1024, "height": 1024 });
    let json = post_json(&url, Some(("Bearer", key)), body, Duration::from_secs(30)).await?;
    let id = first_string(&json, &["data.id", "id"]).ok_or_else(|| t("Unexpected API response."))?;
    let result_url = format!("https://api.wavespeed.ai/api/v3/predictions/{id}/result");
    let deadline = Instant::now() + IMAGE_TIMEOUT;
    let out = poll_loop!(deadline, {
        let (status, bytes, _) = get_bytes(&result_url, Some(("Bearer", key)), &[], Duration::from_secs(20), net::MAX_BODY).await?;
        if status != 200 {
            Err(status_error(status, &net::error_detail(&bytes)))
        } else {
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            let state = first_string(&body, &["data.status", "status"]).unwrap_or_default().to_lowercase();
            if state.contains("success") || state.contains("completed") {
                Ok(Some(body))
            } else if state.contains("fail") {
                Err(t("The provider could not make it."))
            } else {
                Ok(None)
            }
        }
    })?;
    let url = first_string(&out, &["data.outputs.0", "data.outputs.0.url", "outputs.0", "outputs.0.url"]).ok_or_else(|| t("The provider did not return an image."))?;
    let bytes = download(&url, net::MAX_BODY).await?;
    finish_image("wavespeed", prompt, bytes, Some(url))
}

// ── Video jobs ────────────────────────────────────────────────────────────────

const VIDEO_POLL_TIMEOUT: Duration = Duration::from_secs(20);

fn new_job_id() -> String {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("vid-{millis}-{}", std::process::id())
}

fn job_view(id: &str, state: &JobState) -> MediaJob {
    MediaJob {
        job_id: id.into(),
        provider: state.provider.clone(),
        kind: "video".into(),
        prompt: state.prompt.clone(),
        status: state.status.clone(),
        file: state.file.clone(),
        error: state.error.clone(),
    }
}

/// Start a video. Returns a job at once — the island polls `job_status`
/// while the provider renders. Only providers with `video: true` can start
/// one; the rest answer with the same unknown-provider error as images.
pub async fn start_video(provider_id: &str, prompt: &str) -> Result<MediaJob, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(t("Describe the video first."));
    }
    if prompt.chars().count() > 1500 {
        return Err(t("That prompt is too long — keep it under 1500 characters."));
    }
    let p = provider(provider_id).ok_or_else(|| tf("Unknown media provider: {provider}", &[("provider", provider_id)]))?;
    if !p.video {
        return Err(tf("Unknown media provider: {provider}", &[("provider", provider_id)]));
    }
    let key = key_for(p)?;
    let resume = match p.id {
        "pollinations" => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            start_pollinations_video(&key, prompt).await?
        }
        "replicate" => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            start_replicate_video(&key, prompt).await?
        }
        "fal" => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            start_fal_video(&key, prompt).await?
        }
        _ => return Err(tf("Unknown media provider: {provider}", &[("provider", provider_id)])),
    };
    let job_id = new_job_id();
    let state = JobState {
        provider: p.id.into(),
        prompt: prompt.into(),
        resume,
        status: "working".into(),
        file: None,
        error: None,
    };
    let view = job_view(&job_id, &state);
    jobs().insert(job_id, state);
    Ok(view)
}

/// Pollinations video: a GET with `Prefer: respond-async`. A 202 (or a JSON
/// answer carrying a job id) means "check the Jobs API"; a 200 with video
/// bytes means it already finished.
async fn start_pollinations_video(key: &str, prompt: &str) -> Result<Resume, String> {
    let url = format!("https://gen.pollinations.ai/video/{}?model=veo-3.1-fast", encode_segment(prompt));
    let (status, bytes, content_type) = get_bytes(&url, Some(("Bearer", key)), &[("Prefer", "respond-async")], Duration::from_secs(30), net::MAX_BODY).await?;
    if status == 200 && content_type.as_deref().unwrap_or("").starts_with("video/") {
        let done = finish_video("pollinations", prompt, bytes)?;
        let job_id = new_job_id();
        jobs().insert(
            job_id.clone(),
            JobState {
                provider: "pollinations".into(),
                prompt: prompt.into(),
                resume: Resume::PollinationsJob { job_id: String::new() },
                status: "done".into(),
                file: Some(done.file),
                error: None,
            },
        );
        // The caller inserts its own job; signal "already done" through a
        // job id that job_status recognises as finished without polling.
        return Ok(Resume::PollinationsJob { job_id: format!("done:{job_id}") });
    }
    if status == 202 || status == 200 {
        if let Ok(json) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(id) = first_string(&json, &["id", "jobId", "data.id"]) {
                return Ok(Resume::PollinationsJob { job_id: id });
            }
        }
    }
    Err(status_error(status, &net::error_detail(&bytes)))
}

async fn start_replicate_video(key: &str, prompt: &str) -> Result<Resume, String> {
    let url = "https://api.replicate.com/v1/models/minimax/video-01/predictions";
    let json = post_json(url, Some(("Token", key)), json!({ "input": { "prompt": prompt } }), Duration::from_secs(30)).await?;
    let get_url = first_string(&json, &["urls.get"]).ok_or_else(|| t("Unexpected API response."))?;
    Ok(Resume::Replicate { get_url })
}

async fn start_fal_video(key: &str, prompt: &str) -> Result<Resume, String> {
    let url = "https://queue.fal.run/fal-ai/minimax/h3-max/text-to-video";
    let json = post_json(url, Some(("Key", key)), json!({ "prompt": prompt }), Duration::from_secs(30)).await?;
    let status_url = first_string(&json, &["status_url"]).ok_or_else(|| t("Unexpected API response."))?;
    let response_url = first_string(&json, &["response_url"]).ok_or_else(|| t("Unexpected API response."))?;
    Ok(Resume::Fal { status_url, response_url })
}

/// One status check for a video job. The island calls this every few seconds;
/// each call does at most one provider request, so the chat never blocks.
pub async fn job_status(job_id: &str) -> Result<MediaJob, String> {
    let (provider, prompt, resume, status, file, error) = {
        let map = jobs();
        let state = map.get(job_id).ok_or_else(|| t("Unknown video job."))?;
        (
            state.provider.clone(),
            state.prompt.clone(),
            match &state.resume {
                Resume::PollinationsJob { job_id } => Resume::PollinationsJob { job_id: job_id.clone() },
                Resume::Replicate { get_url } => Resume::Replicate { get_url: get_url.clone() },
                Resume::Fal { status_url, response_url } => Resume::Fal {
                    status_url: status_url.clone(),
                    response_url: response_url.clone(),
                },
            },
            state.status.clone(),
            state.file.clone(),
            state.error.clone(),
        )
    };
    if status != "working" {
        return Ok(MediaJob {
            job_id: job_id.into(),
            provider,
            kind: "video".into(),
            prompt,
            status,
            file,
            error,
        });
    }
    // A Pollinations video that finished while starting is stored under a
    // "done:<job>" marker; its file lives in the stored job, not here.
    if let Resume::PollinationsJob { job_id: inner } = &resume {
        if let Some(done_id) = inner.strip_prefix("done:") {
            let file = {
                let map = jobs();
                map.get(done_id).and_then(|s| s.file.clone())
            };
            let mut map = jobs();
            if let Some(state) = map.get_mut(job_id) {
                state.status = "done".into();
                state.file = file.clone();
            }
            return Ok(MediaJob {
                job_id: job_id.into(),
                provider,
                kind: "video".into(),
                prompt,
                status: "done".into(),
                file,
                error: None,
            });
        }
    }
    let key = self::provider(&provider)
        .and_then(|p| p.key)
        .and_then(secrets::get);
    let outcome = check_video(&provider, &resume, key.as_deref()).await;
    let mut map = jobs();
    let state = map.get_mut(job_id).ok_or_else(|| t("Unknown video job."))?;
    match outcome {
        Ok(Some(done)) => {
            state.status = "done".into();
            state.file = Some(done.file);
        }
        Ok(None) => {}
        Err(e) => {
            state.status = "failed".into();
            state.error = Some(e);
        }
    }
    Ok(job_view(job_id, state))
}

/// One poll of the provider behind a running video job: `Ok(Some(file))`
/// when the MP4 is downloaded, `Ok(None)` while it still renders, `Err`
/// when the provider failed it.
async fn check_video(provider: &str, resume: &Resume, key: Option<&str>) -> Result<Option<MediaResult>, String> {
    match resume {
        Resume::PollinationsJob { job_id } => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            let url = format!("https://gen.pollinations.ai/v1/jobs/{job_id}");
            let (status, bytes, content_type) = get_bytes(&url, Some(("Bearer", key)), &[], VIDEO_POLL_TIMEOUT, 128 * 1024 * 1024).await?;
            if status == 200 && content_type.as_deref().unwrap_or("").starts_with("video/") {
                let prompt = String::new();
                return Ok(Some(finish_video(provider, &prompt, bytes)?));
            }
            if status != 200 {
                return Err(status_error(status, &net::error_detail(&bytes)));
            }
            let json: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            let state = first_string(&json, &["status", "data.status"]).unwrap_or_default().to_lowercase();
            if state.contains("fail") {
                return Err(t("The provider could not make it."));
            }
            if state.contains("complete") || state.contains("success") || state.contains("done") {
                if let Some(url) = first_string(&json, &["result_url", "data.result_url", "url", "data.url"]) {
                    let bytes = download(&url, 128 * 1024 * 1024).await?;
                    return Ok(Some(finish_video(provider, "", bytes)?));
                }
                return Err(t("The provider did not return a video."));
            }
            Ok(None)
        }
        Resume::Replicate { get_url } => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            let (status, bytes, _) = get_bytes(get_url, Some(("Token", key)), &[], VIDEO_POLL_TIMEOUT, net::MAX_BODY).await?;
            if status != 200 {
                return Err(status_error(status, &net::error_detail(&bytes)));
            }
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            match body.get("status").and_then(Value::as_str) {
                Some("succeeded") => Ok(Some(replicate_output(&body, key, "", true).await?)),
                Some("failed") | Some("canceled") => Err(t("The provider could not make it.")),
                _ => Ok(None),
            }
        }
        Resume::Fal { status_url, response_url } => {
            let key = key.ok_or_else(|| t("No API key — add it in Settings."))?;
            let (status, bytes, _) = get_bytes(status_url, Some(("Key", key)), &[], VIDEO_POLL_TIMEOUT, net::MAX_BODY).await?;
            if status != 200 {
                return Err(status_error(status, &net::error_detail(&bytes)));
            }
            let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
            match body.get("status").and_then(Value::as_str) {
                Some("COMPLETED") => {
                    let (status, bytes, _) = get_bytes(response_url, Some(("Key", key)), &[], Duration::from_secs(30), net::MAX_BODY).await?;
                    if status != 200 {
                        return Err(status_error(status, &net::error_detail(&bytes)));
                    }
                    let body: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
                    let url = first_string(&body, &["video.url", "video_url"]).ok_or_else(|| t("The provider did not return a video."))?;
                    let bytes = download(&url, 128 * 1024 * 1024).await?;
                    Ok(Some(finish_video(provider, "", bytes)?))
                }
                Some("FAILED") => Err(t("The provider could not make it.")),
                _ => Ok(None),
            }
        }
    }
}

// ── Opening a finished file ───────────────────────────────────────────────────

/// The media folder, for the open/reveal commands to check a path against.
fn media_dir_path() -> PathBuf {
    crate::settings::local_dir().join("media")
}

/// A path the island asks to open: only ever a file our own media folder
/// holds, so a crafted path can never open anything else on the computer.
fn checked_media_file(path: &str) -> Result<PathBuf, String> {
    let dir = media_dir_path();
    let file = PathBuf::from(path);
    let canon_dir = dir.canonicalize().unwrap_or(dir.clone());
    let canon_file = file.canonicalize().map_err(|_| t("That file is not here anymore."))?;
    if !canon_file.starts_with(&canon_dir) {
        return Err(t("That file is not here anymore."));
    }
    Ok(canon_file)
}

/// Open a finished image or video with the app Windows would use for it.
pub fn open_file(path: &str) -> Result<(), String> {
    let file = checked_media_file(path)?;
    crate::platform::open_url(&file.to_string_lossy());
    Ok(())
}

/// Show a finished image or video in Explorer.
pub fn reveal_file(path: &str) -> Result<(), String> {
    let file = checked_media_file(path)?;
    crate::platform::reveal_folder(&file.to_string_lossy());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_one_key_per_keyed_provider_and_none_for_the_free_one() {
        for p in PROVIDERS {
            match p.key {
                Some(key) => assert!(crate::secrets::KNOWN_KEYS.contains(&key), "{}", key),
                None => assert_eq!(p.id, "pollinations-classic"),
            }
            assert!(p.image || p.video, "{}", p.id);
        }
        assert!(provider("pollinations-classic").unwrap().key.is_none());
        assert!(provider("pollinations").unwrap().video);
        assert!(!provider("together").unwrap().video);
        assert!(!provider("stability").unwrap().video);
        assert!(!provider("leonardo").unwrap().video);
        assert!(!provider("wavespeed").unwrap().video);
        assert!(provider("100milionseek").is_none(), "text only: no media provider");
    }

    #[test]
    fn a_prompt_never_becomes_a_path_or_a_query() {
        assert_eq!(encode_segment("a cat"), "a%20cat");
        assert_eq!(encode_segment("a/b?c=d&e"), "a%2Fb%3Fc%3Dd%26e");
        assert_eq!(encode_segment("naïve-café_1.2~x"), "na%C3%AFve-caf%C3%A9_1.2~x");
        assert_eq!(encode_segment(""), "");
    }

    #[test]
    fn the_classic_url_is_a_plain_get_with_the_prompt_as_one_segment() {
        let url = format!("https://image.pollinations.ai/prompt/{}?width=768&height=768&model=flux&nologo=false", encode_segment("a red fox"));
        assert_eq!(url, "https://image.pollinations.ai/prompt/a%20red%20fox?width=768&height=768&model=flux&nologo=false");
    }

    #[test]
    fn first_string_reads_nested_paths_and_skips_empty_ones() {
        let json = json!({"data": [{"b64_json": "", "url": "https://x/y.jpg"}], "artifacts": [{"base64": "aGVsbG8="}]});
        assert_eq!(first_string(&json, &["data.0.b64_json", "data.0.url"]).as_deref(), Some("https://x/y.jpg"));
        assert_eq!(first_string(&json, &["artifacts.0.base64"]).as_deref(), Some("aGVsbG8="));
        assert_eq!(first_string(&json, &["nope", "also.nope"]), None);
    }

    #[test]
    fn base64_decodes_the_vectors() {
        assert_eq!(decode_b64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_b64("Zg==").unwrap(), b"f");
        assert_eq!(decode_b64("").unwrap(), b"");
        assert!(decode_b64("!!!").is_none());
        assert!(decode_b64("aGVsbG8").is_none());
    }

    #[test]
    fn mime_is_read_from_magic_bytes() {
        assert_eq!(mime_of(&[0xFF, 0xD8, 0xFF, 0xE0]), "image/jpeg");
        assert_eq!(mime_of(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]), "image/png");
        assert_eq!(ext_of(&[0x89, 0x50, 0x4E, 0x47]), "png");
        assert_eq!(ext_of(&[0xFF, 0xD8, 0xFF]), "jpg");
    }

    #[test]
    fn status_errors_say_what_to_do() {
        assert!(status_error(401, "x").contains("refused the key"));
        assert!(status_error(402, "x").contains("credits"));
        assert!(status_error(429, "x").contains("wait"));
    }
}
