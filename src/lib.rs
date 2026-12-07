//! Oxide Launcher core: fast, parallel Minecraft Java Edition installer + launch-command builder.
//!
//! Speed tricks: one pooled HTTP/2 client, up to N concurrent downloads, size-based skip of files
//! already on disk (SHA-1 only when `verify` is set), cached version JSON (works offline after
//! first install), atomic writes via temp file + rename.

use anyhow::{bail, Context, Result};
use futures::{stream, StreamExt};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[cfg(feature = "android")]
pub mod jni_api;

pub const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const ASSET_URL: &str = "https://resources.download.minecraft.net";

// ───────────────────────── Mojang JSON models ─────────────────────────

#[derive(Deserialize, Debug, Clone)]
pub struct Manifest {
    pub latest: Latest,
    pub versions: Vec<ManifestEntry>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct Latest {
    pub release: String,
    pub snapshot: String,
}
#[derive(Deserialize, Debug, Clone)]
pub struct ManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Artifact {
    pub path: Option<String>,
    pub url: String,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct VersionJson {
    pub id: String,
    pub main_class: String,
    pub asset_index: AssetIndexRef,
    pub downloads: VersionDownloads,
    pub libraries: Vec<Library>,
    pub arguments: Option<Arguments>,
    pub minecraft_arguments: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct AssetIndexRef {
    pub id: String,
    pub url: String,
}
#[derive(Deserialize, Debug, Clone)]
pub struct VersionDownloads {
    pub client: Artifact,
}
#[derive(Deserialize, Debug, Clone)]
pub struct Library {
    pub name: String,
    pub downloads: Option<LibDownloads>,
    pub rules: Option<Vec<Rule>>,
    pub natives: Option<HashMap<String, String>>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct LibDownloads {
    pub artifact: Option<Artifact>,
    pub classifiers: Option<HashMap<String, Artifact>>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct Rule {
    pub action: String,
    pub os: Option<OsRule>,
    pub features: Option<HashMap<String, bool>>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct OsRule {
    pub name: Option<String>,
    pub arch: Option<String>,
}
#[derive(Deserialize, Debug, Clone)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Arg>,
    #[serde(default)]
    pub jvm: Vec<Arg>,
}
#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum Arg {
    Plain(String),
    Cond { rules: Vec<Rule>, value: OneOrMany },
}
#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}
#[derive(Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObj>,
}
#[derive(Deserialize)]
struct AssetObj {
    hash: String,
    size: u64,
}

// ───────────────────────── Platform + rules ─────────────────────────

/// Which OS/arch Mojang's rules are evaluated against. On Android use `Platform::android()`
/// (rules treat it as linux/aarch64, same as PojavLauncher).
#[derive(Clone, Debug)]
pub struct Platform {
    pub os: String,   // "linux" | "windows" | "osx"
    pub arch: String, // "x86" | "x86_64" | "aarch64"
}
impl Platform {
    pub fn detect() -> Self {
        let os = match std::env::consts::OS {
            "windows" => "windows",
            "macos" => "osx",
            _ => "linux",
        };
        Self { os: os.into(), arch: std::env::consts::ARCH.into() }
    }
    pub fn android() -> Self {
        Self { os: "linux".into(), arch: "aarch64".into() }
    }
    fn sep(&self) -> &'static str {
        if self.os == "windows" { ";" } else { ":" }
    }
}

fn rule_applies(r: &Rule, p: &Platform, feats: &[&str]) -> bool {
    if let Some(os) = &r.os {
        if let Some(n) = &os.name {
            if n != &p.os { return false; }
        }
        if let Some(a) = &os.arch {
            if a != &p.arch { return false; }
        }
    }
    if let Some(f) = &r.features {
        for (k, want) in f {
            if feats.contains(&k.as_str()) != *want { return false; }
        }
    }
    true
}

fn allowed(rules: &Option<Vec<Rule>>, p: &Platform, feats: &[&str]) -> bool {
    let Some(rules) = rules else { return true };
    if rules.is_empty() { return true; }
    let mut ok = false;
    for r in rules {
        if rule_applies(r, p, feats) {
            ok = r.action == "allow";
        }
    }
    ok
}

// ───────────────────────── Progress ─────────────────────────

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}
impl Progress {
    pub fn snapshot(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }
}

// ───────────────────────── Downloading ─────────────────────────

struct Job {
    url: String,
    path: PathBuf,
    sha1: Option<String>,
    size: Option<u64>,
}

pub fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("oxide-launcher/0.1")
        .pool_max_idle_per_host(64)
        .tcp_nodelay(true)
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()?)
}

fn sha1_hex(data: &[u8]) -> String {
    hex::encode(Sha1::digest(data))
}

async fn is_fresh(job: &Job, verify: bool) -> bool {
    let Ok(meta) = tokio::fs::metadata(&job.path).await else { return false };
    if let Some(sz) = job.size {
        if meta.len() != sz { return false; }
    }
    if verify {
        if let Some(h) = &job.sha1 {
            return match tokio::fs::read(&job.path).await {
                Ok(b) => &sha1_hex(&b) == h,
                Err(_) => false,
            };
        }
    }
    true
}

async fn fetch_one(c: &reqwest::Client, job: &Job, verify: bool) -> Result<()> {
    if is_fresh(job, verify).await { return Ok(()); }
    if let Some(parent) = job.path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut last = None;
    for attempt in 0..4u64 {
        let res: Result<()> = async {
            let bytes = c.get(&job.url).send().await?.error_for_status()?.bytes().await?;
            if let Some(h) = &job.sha1 {
                if &sha1_hex(&bytes) != h { bail!("sha1 mismatch for {}", job.url); }
            }
            let tmp = job.path.with_extension("part");
            tokio::fs::write(&tmp, &bytes).await?;
            tokio::fs::rename(&tmp, &job.path).await?;
            Ok(())
        }
        .await;
        match res {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(250 * (attempt + 1))).await;
            }
        }
    }
    Err(last.unwrap()).with_context(|| format!("failed: {}", job.url))
}

async fn run_jobs(c: &reqwest::Client, jobs: Vec<Job>, conc: usize, verify: bool, prog: &Arc<Progress>) -> Result<()> {
    prog.total.fetch_add(jobs.len() as u64, Ordering::Relaxed);
    let mut s = stream::iter(jobs)
        .map(|j| {
            let c = c.clone();
            let prog = prog.clone();
            async move {
                let r = fetch_one(&c, &j, verify).await;
                prog.done.fetch_add(1, Ordering::Relaxed);
                r
            }
        })
        .buffer_unordered(conc);
    while let Some(r) = s.next().await {
        r?;
    }
    Ok(())
}

// ───────────────────────── Public API ─────────────────────────

pub async fn fetch_manifest(c: &reqwest::Client) -> Result<Manifest> {
    Ok(c.get(MANIFEST_URL).send().await?.error_for_status()?.json().await?)
}

#[derive(Clone)]
pub struct InstallOptions {
    pub concurrency: usize,
    pub verify_sha1: bool,
    pub platform: Platform,
}
impl Default for InstallOptions {
    fn default() -> Self {
        Self { concurrency: 64, verify_sha1: false, platform: Platform::detect() }
    }
}

fn version_json_path(game_dir: &Path, id: &str) -> PathBuf {
    game_dir.join("versions").join(id).join(format!("{id}.json"))
}

pub fn load_version(game_dir: &Path, id: &str) -> Result<VersionJson> {
    let p = version_json_path(game_dir, id);
    let txt = std::fs::read_to_string(&p).with_context(|| format!("version {id} not installed"))?;
    Ok(serde_json::from_str(&txt)?)
}

fn lib_artifact<'a>(l: &'a Library, p: &Platform) -> Option<&'a Artifact> {
    l.downloads.as_ref()?.artifact.as_ref().filter(|_| {
        // modern libs carry their own rules; "natives-*" jars are only used if they pass them
        let _ = p;
        true
    })
}

fn native_artifact<'a>(l: &'a Library, p: &Platform) -> Option<&'a Artifact> {
    let class = l.natives.as_ref()?.get(&p.os)?.replace("${arch}", if p.arch.contains("64") { "64" } else { "32" });
    l.downloads.as_ref()?.classifiers.as_ref()?.get(&class)
}

/// Download everything needed to run `id` ("latest" allowed). Returns the resolved version id.
pub async fn install(game_dir: &Path, id: &str, o: &InstallOptions, prog: Arc<Progress>) -> Result<String> {
    let c = http_client()?;
    let mut id = id.to_string();
    if id == "latest" {
        id = fetch_manifest(&c).await?.latest.release;
    }

    // 1. version JSON (cached on disk → instant on repeat launches, works offline)
    let vpath = version_json_path(game_dir, &id);
    if !vpath.exists() {
        let m = fetch_manifest(&c).await?;
        let e = m.versions.iter().find(|v| v.id == id).with_context(|| format!("unknown version {id}"))?;
        let txt = c.get(&e.url).send().await?.error_for_status()?.text().await?;
        tokio::fs::create_dir_all(vpath.parent().unwrap()).await?;
        tokio::fs::write(&vpath, txt).await?;
    }
    let v: VersionJson = serde_json::from_str(&tokio::fs::read_to_string(&vpath).await?)?;

    // 2. asset index
    let idx_path = game_dir.join("assets/indexes").join(format!("{}.json", v.asset_index.id));
    if !idx_path.exists() {
        let txt = c.get(&v.asset_index.url).send().await?.error_for_status()?.text().await?;
        tokio::fs::create_dir_all(idx_path.parent().unwrap()).await?;
        tokio::fs::write(&idx_path, txt).await?;
    }
    let idx: AssetIndex = serde_json::from_str(&tokio::fs::read_to_string(&idx_path).await?)?;

    // 3. build the job list
    let mut jobs = vec![Job {
        url: v.downloads.client.url.clone(),
        path: game_dir.join("versions").join(&id).join(format!("{id}.jar")),
        sha1: v.downloads.client.sha1.clone(),
        size: v.downloads.client.size,
    }];
    let mut native_jars = vec![];
    for l in &v.libraries {
        if !allowed(&l.rules, &o.platform, &[]) { continue; }
        if let Some(a) = lib_artifact(l, &o.platform) {
            jobs.push(Job {
                url: a.url.clone(),
                path: game_dir.join("libraries").join(a.path.clone().unwrap_or_default()),
                sha1: a.sha1.clone(),
                size: a.size,
            });
        }
        if let Some(a) = native_artifact(l, &o.platform) {
            let path = game_dir.join("libraries").join(a.path.clone().unwrap_or_default());
            native_jars.push(path.clone());
            jobs.push(Job { url: a.url.clone(), path, sha1: a.sha1.clone(), size: a.size });
        }
    }
    for obj in idx.objects.values() {
        let pre = &obj.hash[..2];
        jobs.push(Job {
            url: format!("{ASSET_URL}/{pre}/{}", obj.hash),
            path: game_dir.join("assets/objects").join(pre).join(&obj.hash),
            sha1: Some(obj.hash.clone()),
            size: Some(obj.size),
        });
    }

    // 4. go wide
    run_jobs(&c, jobs, o.concurrency.max(1), o.verify_sha1, &prog).await?;

    // 5. extract legacy natives (≤1.18). Modern LWJGL extracts its own from the classpath jars.
    if !native_jars.is_empty() {
        let dir = game_dir.join("versions").join(&id).join("natives");
        tokio::task::spawn_blocking(move || extract_natives(&native_jars, &dir)).await??;
    }
    Ok(id)
}

fn extract_natives(jars: &[PathBuf], dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for jar in jars {
        let mut z = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            if f.is_dir() || f.name().starts_with("META-INF") { continue; }
            let Some(name) = Path::new(f.name()).file_name().map(|n| n.to_owned()) else { continue };
            let out = dir.join(name);
            if out.exists() { continue; }
            let mut o = std::fs::File::create(out)?;
            std::io::copy(&mut f, &mut o)?;
        }
    }
    Ok(())
}

// ───────────────────────── Launch command ─────────────────────────

#[derive(Clone)]
pub struct LaunchOptions {
    pub username: String,
    pub uuid: Option<String>,
    /// "0" for offline. Put a real Microsoft/Minecraft token here for online play.
    pub access_token: String,
    pub java: String,
    pub max_ram_mb: u32,
    pub extra_jvm: Vec<String>,
    pub resolution: Option<(u32, u32)>,
    pub platform: Platform,
}
impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            username: "Player".into(),
            uuid: None,
            access_token: "0".into(),
            java: "java".into(),
            max_ram_mb: 2048,
            extra_jvm: vec![],
            resolution: None,
            platform: Platform::detect(),
        }
    }
}

pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
}

/// Deterministic offline UUID (same algorithm as the vanilla server: MD5 of "OfflinePlayer:<name>").
pub fn offline_uuid(name: &str) -> String {
    let mut d = md5::compute(format!("OfflinePlayer:{name}")).0;
    d[6] = (d[6] & 0x0f) | 0x30;
    d[8] = (d[8] & 0x3f) | 0x80;
    let h = hex::encode(d);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn subst(s: &str, m: &HashMap<&str, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in m {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

fn expand(args: &[Arg], p: &Platform, feats: &[&str], m: &HashMap<&str, String>) -> Vec<String> {
    let mut out = vec![];
    for a in args {
        match a {
            Arg::Plain(s) => out.push(subst(s, m)),
            Arg::Cond { rules, value } => {
                if allowed(&Some(rules.clone()), p, feats) {
                    match value {
                        OneOrMany::One(s) => out.push(subst(s, m)),
                        OneOrMany::Many(v) => out.extend(v.iter().map(|s| subst(s, m))),
                    }
                }
            }
        }
    }
    out
}

pub fn build_launch(game_dir: &Path, id: &str, o: &LaunchOptions) -> Result<LaunchSpec> {
    let v = load_version(game_dir, id)?;
    let p = &o.platform;

    // classpath
    let mut cp: Vec<String> = vec![];
    for l in &v.libraries {
        if !allowed(&l.rules, p, &[]) { continue; }
        if let Some(a) = lib_artifact(l, p) {
            let s = game_dir.join("libraries").join(a.path.clone().unwrap_or_default()).to_string_lossy().into_owned();
            if !cp.contains(&s) { cp.push(s); }
        }
    }
    cp.push(game_dir.join("versions").join(id).join(format!("{id}.jar")).to_string_lossy().into_owned());

    let mut m: HashMap<&str, String> = HashMap::new();
    let s = |p: PathBuf| p.to_string_lossy().into_owned();
    m.insert("auth_player_name", o.username.clone());
    m.insert("version_name", id.to_string());
    m.insert("game_directory", s(game_dir.to_path_buf()));
    m.insert("assets_root", s(game_dir.join("assets")));
    m.insert("game_assets", s(game_dir.join("assets")));
    m.insert("assets_index_name", v.asset_index.id.clone());
    m.insert("auth_uuid", o.uuid.clone().unwrap_or_else(|| offline_uuid(&o.username)));
    m.insert("auth_access_token", o.access_token.clone());
    m.insert("auth_session", o.access_token.clone());
    m.insert("user_type", "legacy".into());
    m.insert("user_properties", "{}".into());
    m.insert("version_type", v.kind.clone().unwrap_or_else(|| "release".into()));
    m.insert("natives_directory", s(game_dir.join("versions").join(id).join("natives")));
    m.insert("library_directory", s(game_dir.join("libraries")));
    m.insert("classpath_separator", p.sep().into());
    m.insert("launcher_name", "oxide".into());
    m.insert("launcher_version", env!("CARGO_PKG_VERSION").into());
    m.insert("classpath", cp.join(p.sep()));
    m.insert("clientid", "0".into());
    m.insert("auth_xuid", "0".into());
    if let Some((w, h)) = o.resolution {
        m.insert("resolution_width", w.to_string());
        m.insert("resolution_height", h.to_string());
    }
    let feats: Vec<&str> = if o.resolution.is_some() { vec!["has_custom_resolution"] } else { vec![] };

    let (jvm, game) = match (&v.arguments, &v.minecraft_arguments) {
        (Some(a), _) => (expand(&a.jvm, p, &feats, &m), expand(&a.game, p, &feats, &m)),
        (None, Some(legacy)) => (
            vec![
                subst("-Djava.library.path=${natives_directory}", &m),
                "-cp".into(),
                subst("${classpath}", &m),
            ],
            legacy.split_whitespace().map(|t| subst(t, &m)).collect(),
        ),
        _ => bail!("version JSON has no arguments"),
    };

    let mut args = vec![format!("-Xmx{}M", o.max_ram_mb), format!("-Xms{}M", (o.max_ram_mb / 4).max(256))];
    // modest, mobile-friendly GC settings
    args.extend(["-XX:+UseG1GC", "-XX:MaxGCPauseMillis=50", "-XX:+UnlockExperimentalVMOptions"].map(String::from));
    args.extend(o.extra_jvm.clone());
    args.extend(jvm);
    args.push(v.main_class.clone());
    args.extend(game);

    Ok(LaunchSpec { program: o.java.clone(), args, working_dir: game_dir.to_path_buf() })
}

pub fn spawn(spec: &LaunchSpec) -> Result<std::process::Child> {
    Ok(std::process::Command::new(&spec.program).args(&spec.args).current_dir(&spec.working_dir).spawn()?)
}
