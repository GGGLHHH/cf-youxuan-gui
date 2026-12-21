use std::fmt::Display;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use yx_core::{
    DnsRecord, HostKind, HostState, PanelChoice, PanelSite, RecordType, SiteChoice, StateStore,
    StoreError,
};

use crate::app_settings::AppSettings;

/// 存在本机文件夹里:`config.json` 是设置,`state/域名.json` 是每个域名的准备记录。
#[derive(Clone, Debug)]
pub struct FileStateStore {
    folder: PathBuf,
}

impl FileStateStore {
    /// 用系统的应用数据文件夹(Windows 是 %APPDATA%,macOS 是 ~/Library/Application Support)。
    #[must_use]
    pub fn in_app_data() -> Self {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        Self::in_folder(&base.join("cf-youxuan-app"))
    }

    #[must_use]
    pub fn in_folder(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
        }
    }

    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// # Errors
    /// 文件存在但读不了或格式不对。
    pub fn load_settings(&self) -> Result<AppSettings, StoreError> {
        Ok(read_json(&self.folder.join("config.json"))?.unwrap_or_default())
    }

    /// # Errors
    /// 写不了文件。
    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), StoreError> {
        write_json(&self.folder.join("config.json"), settings)
    }

    fn state_file(&self, host: &str) -> PathBuf {
        self.folder.join("state").join(format!("{host}.json"))
    }
}

impl StateStore for FileStateStore {
    fn load(&self, host: &str) -> Result<Option<HostState>, StoreError> {
        let file: Option<StateFile> = read_json(&self.state_file(host))?;
        Ok(file.map(HostState::from))
    }

    fn save(&self, host: &str, state: &HostState) -> Result<(), StoreError> {
        write_json(&self.state_file(host), &StateFile::from(state))
    }

    fn remove(&self, host: &str) -> Result<(), StoreError> {
        match fs::remove_file(self.state_file(host)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(StoreError(error.to_string())),
            _ => Ok(()),
        }
    }

    fn hosts(&self) -> Result<Vec<String>, StoreError> {
        let directory = self.folder.join("state");
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(StoreError(error.to_string())),
        };
        let mut hosts = Vec::new();
        for entry in entries {
            let path = entry.map_err(|error| StoreError(error.to_string()))?.path();
            let is_json = path
                .extension()
                .is_some_and(|extension| extension == "json");
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                && is_json
            {
                hosts.push(stem.to_owned());
            }
        }
        hosts.sort();
        Ok(hosts)
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(StoreError(format!("{}:{error}", path.display()))),
    };
    let value: T = serde_json::from_str(&text)
        .map_err(|error| StoreError(format!("{}:{error}", path.display())))?;
    Ok(Some(value))
}

/// 先写临时文件再改名,写到一半断电也不会留下坏文件。
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let failed = |error: &dyn Display| StoreError(format!("{}:{error}", path.display()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| failed(&error))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|error| failed(&error))?;
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, text).map_err(|error| failed(&error))?;
    fs::rename(&temporary, path).map_err(|error| failed(&error))
}

/// 准备记录在文件里的样子。
#[derive(Serialize, Deserialize)]
struct StateFile {
    kind: String,
    zone: String,
    origin: String,
    #[serde(default)]
    source: Vec<String>,
    /// 空 = 自动匹配,`-` = 手动加,其余是服务器名称。
    #[serde(default)]
    panel: String,
    /// 空 = 自动,`+` = 新建,其余是网站名称。
    #[serde(default)]
    site: String,
    #[serde(default)]
    proxy: Option<String>,
    #[serde(default)]
    probe_object: Option<String>,
    #[serde(default)]
    origin_certificate: Option<String>,
    /// 工具新建的网站:(编号, 名称)。
    #[serde(default)]
    created_site: Option<CreatedSiteFile>,
    #[serde(default)]
    bucket: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    bound: bool,
    #[serde(default)]
    original: Vec<RecordFile>,
}

#[derive(Serialize, Deserialize)]
struct CreatedSiteFile {
    id: u64,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct RecordFile {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    content: String,
    proxied: bool,
    ttl: u32,
    #[serde(default)]
    comment: Option<String>,
}

impl From<&HostState> for StateFile {
    fn from(state: &HostState) -> Self {
        Self {
            kind: match state.kind {
                HostKind::Web => "web".to_owned(),
                HostKind::Media => "media".to_owned(),
            },
            zone: state.zone.clone(),
            origin: state.origin.clone(),
            source: state.source.clone(),
            panel: match &state.panel {
                PanelChoice::Auto => String::new(),
                PanelChoice::Manual => "-".to_owned(),
                PanelChoice::Server(name) => name.clone(),
            },
            site: match &state.site {
                SiteChoice::Auto => String::new(),
                SiteChoice::New => "+".to_owned(),
                SiteChoice::Named(name) => name.clone(),
            },
            proxy: state.proxy.clone(),
            probe_object: state.probe_object.clone(),
            origin_certificate: state.origin_certificate.clone(),
            created_site: state.created_site.as_ref().map(|site| CreatedSiteFile {
                id: site.id,
                name: site.name.clone(),
            }),
            bucket: state.bucket.clone(),
            path: state.path.clone(),
            ready: state.ready,
            target: state.target.clone(),
            bound: state.bound,
            original: state.original.iter().map(RecordFile::from).collect(),
        }
    }
}

impl From<StateFile> for HostState {
    fn from(file: StateFile) -> Self {
        Self {
            kind: if file.kind == "media" {
                HostKind::Media
            } else {
                HostKind::Web
            },
            zone: file.zone,
            origin: file.origin,
            source: file.source,
            panel: match file.panel.as_str() {
                "" => PanelChoice::Auto,
                "-" => PanelChoice::Manual,
                name => PanelChoice::Server(name.to_owned()),
            },
            site: match file.site.as_str() {
                "" => SiteChoice::Auto,
                "+" => SiteChoice::New,
                name => SiteChoice::Named(name.to_owned()),
            },
            proxy: file.proxy,
            probe_object: file.probe_object,
            origin_certificate: file.origin_certificate,
            created_site: file.created_site.map(|site| PanelSite {
                id: site.id,
                name: site.name,
            }),
            bucket: file.bucket,
            path: file.path,
            ready: file.ready,
            target: file.target,
            bound: file.bound,
            original: file.original.into_iter().map(DnsRecord::from).collect(),
        }
    }
}

impl From<&DnsRecord> for RecordFile {
    fn from(record: &DnsRecord) -> Self {
        Self {
            kind: record.kind.as_str().to_owned(),
            name: record.name.clone(),
            content: record.content.clone(),
            proxied: record.proxied,
            ttl: record.ttl,
            comment: record.comment.clone(),
        }
    }
}

impl From<RecordFile> for DnsRecord {
    fn from(file: RecordFile) -> Self {
        let kind: RecordType = file
            .kind
            .parse()
            .unwrap_or(RecordType::Other(file.kind.clone()));
        Self {
            id: None,
            kind,
            name: file.name,
            content: file.content,
            proxied: file.proxied,
            ttl: file.ttl,
            comment: file.comment,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn states_survive_a_round_trip() {
        let folder = env::temp_dir().join(format!("yx-store-{}", process::id()));
        let store = FileStateStore::in_folder(&folder);
        let mut state = HostState::started(HostKind::Media, "example.com", "m-origin.example.com");
        state.bucket = Some("b".to_owned());
        state.original = vec![DnsRecord::proxied(
            RecordType::A,
            "m.example.com",
            "203.0.113.10",
        )];
        store.save("m.example.com", &state).unwrap();
        assert_eq!(store.load("m.example.com").unwrap(), Some(state));
        assert_eq!(store.hosts().unwrap(), vec!["m.example.com"]);
        store.remove("m.example.com").unwrap();
        assert_eq!(store.load("m.example.com").unwrap(), None);
        let _ = fs::remove_dir_all(folder);
    }
}
