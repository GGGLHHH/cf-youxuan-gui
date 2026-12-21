use serde::{Deserialize, Serialize};

/// 本机保存的设置(不含密钥:密钥在凭据管理器里)。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Cloudflare 账号的名字;令牌在凭据管理器里,键是 `cf:名字`。
    #[serde(default)]
    pub accounts: Vec<String>,
    /// 上次用的账号。
    #[serde(default)]
    pub current_account: Option<String>,
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
    /// 优选域名。
    #[serde(default)]
    pub preferred: String,
}

impl AppSettings {
    /// Cloudflare 令牌在凭据管理器里的键。
    #[must_use]
    pub fn token_key(account: &str) -> String {
        format!("cf:{account}")
    }
}

/// 面板种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelKind {
    #[serde(rename = "bt")]
    Bt,
    #[serde(rename = "1panel")]
    OnePanel,
}

impl PanelKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Bt => "宝塔",
            Self::OnePanel => "1Panel",
        }
    }
}

/// 一台服务器。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub name: String,
    pub panel: PanelKind,
    pub connection: ServerConnection,
    /// 这台服务器的 IP(SSH 地址或面板地址里的主机),用来和源站地址对上。
    #[serde(default)]
    pub addresses: Vec<String>,
}

impl ServerEntry {
    /// 这台服务器某项密钥在凭据管理器里的键:`password`、`key`、`passphrase`、`api`。
    #[must_use]
    pub fn secret_key(&self, part: &str) -> String {
        format!("server:{}:{part}", self.name)
    }
}

/// 怎么连面板。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum ServerConnection {
    /// SSH 到服务器上,在本机调面板接口:不用面板密钥,也不受白名单限制。
    Ssh {
        host: String,
        port: u16,
        user: String,
        login: SshLogin,
    },
    /// 直接连面板地址,用 API 密钥。
    Api { url: String },
}

/// SSH 用什么登录。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshLogin {
    Password,
    Key,
}
