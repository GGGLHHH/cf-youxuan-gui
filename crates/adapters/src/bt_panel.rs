use serde_json::{Value, json};
use yx_core::{OriginCertificate, Panel, PanelError, PanelSite};

use crate::hex;
use crate::panel_transport::{DirectBody, PanelTransport, parse_json, unix_seconds};
use crate::ssh_session::SshSession;

const NAME: &str = "宝塔";

/// 宝塔面板。签名:`request_token = md5(时间 + md5(API 密钥))`。
pub struct BtPanel {
    transport: PanelTransport,
    url: String,
    /// 面板里存的就是密钥的 md5。
    token: String,
}

impl BtPanel {
    /// 在服务器上读宝塔的端口和 API 设置,走本机 127.0.0.1 调接口。
    ///
    /// # Errors
    /// 服务器上没有宝塔,或 API 没开、白名单里没有 127.0.0.1。
    pub fn try_new_over_ssh(ssh: SshSession) -> Result<Self, PanelError> {
        let port = ssh
            .read("/www/server/panel/data/port.pl")
            .unwrap_or_default()
            .trim()
            .to_owned();
        if port.is_empty() {
            return Err(PanelError("这台服务器上没找到宝塔面板".to_owned()));
        }
        let scheme = if ssh.read("/www/server/panel/data/ssl.pl").is_some() {
            "https"
        } else {
            "http"
        };
        let config = parse_json(
            &ssh.read("/www/server/panel/config/api.json")
                .unwrap_or_else(|| "{}".to_owned()),
            NAME,
        )?;
        let token = config["token"].as_str().unwrap_or_default().to_owned();
        if config["open"].as_bool() != Some(true) || token.is_empty() {
            return Err(PanelError(
                "宝塔没有开启 API：面板设置 → API 接口 → 开启，白名单加上 127.0.0.1".to_owned(),
            ));
        }
        let allowed: Vec<&str> = config["limit_addr"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !allowed.contains(&"127.0.0.1") && !allowed.contains(&"*") {
            return Err(PanelError(
                "宝塔 API 的 IP 白名单里没有 127.0.0.1，请在 面板设置 → API 接口 里加上".to_owned(),
            ));
        }
        Ok(Self {
            transport: PanelTransport::Ssh(ssh),
            url: format!("{scheme}://127.0.0.1:{port}"),
            token,
        })
    }

    /// 直接连面板地址。
    #[must_use]
    pub fn new_direct(url: &str, api_key: &str) -> Self {
        let transport = PanelTransport::direct(url);
        let url = match &transport {
            PanelTransport::Direct { base_url, .. } => base_url.clone(),
            PanelTransport::Ssh(_) => String::new(),
        };
        Self {
            transport,
            url,
            token: hex::md5(api_key.trim()),
        }
    }

    fn post(&self, path: &str, fields: &[(&str, String)]) -> Result<Value, PanelError> {
        let now = unix_seconds();
        let mut data: Vec<(String, String)> = fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        data.push((
            "request_token".to_owned(),
            hex::md5(&format!("{now}{}", self.token)),
        ));
        data.push(("request_time".to_owned(), now));
        let url = format!("{}{path}", self.url);
        let text = match &self.transport {
            PanelTransport::Ssh(ssh) => {
                let options: Vec<(String, String)> = data
                    .iter()
                    .map(|(key, value)| ("data-urlencode".to_owned(), format!("{key}={value}")))
                    .collect();
                ssh.curl(&url, &options).map_err(PanelError)?
            }
            PanelTransport::Direct { agent, .. } => PanelTransport::send_direct(
                agent,
                "POST",
                &url,
                &[],
                &DirectBody::Form(&data),
                NAME,
            )?,
        };
        let document = parse_json(&text, NAME)?;
        if document["status"].as_bool() == Some(false) {
            return Err(PanelError(format!(
                "宝塔：{}",
                document["msg"].as_str().unwrap_or("出错了")
            )));
        }
        Ok(document)
    }
}

impl Panel for BtPanel {
    fn name(&self) -> &str {
        NAME
    }

    fn sites(&self) -> Result<Vec<PanelSite>, PanelError> {
        let fields = [
            ("table", "sites".to_owned()),
            ("limit", "1000".to_owned()),
            ("p", "1".to_owned()),
            ("search", String::new()),
        ];
        let document = self.post("/data?action=getData", &fields)?;
        Ok(document["data"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some(PanelSite {
                            id: row["id"].as_u64()?,
                            name: row["name"].as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn domains(&self, site: &PanelSite) -> Result<Vec<String>, PanelError> {
        let fields = [
            ("table", "domain".to_owned()),
            ("list", "True".to_owned()),
            ("search", site.id.to_string()),
        ];
        let document = self.post("/data?action=getData", &fields)?;
        let rows = if document.is_array() {
            &document
        } else {
            &document["data"]
        };
        Ok(rows
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["name"].as_str())
                    .map(str::to_lowercase)
                    .collect()
            })
            .unwrap_or_default())
    }

    fn create_site(&self, domain: &str, proxy: Option<&str>) -> Result<PanelSite, PanelError> {
        let webname = json!({"domain": domain, "domainlist": [], "count": 0}).to_string();
        let fields = [
            ("webname", webname),
            ("path", format!("/www/wwwroot/{domain}")),
            ("type_id", "0".to_owned()),
            ("type", "PHP".to_owned()),
            ("version", "00".to_owned()),
            ("port", "80".to_owned()),
            ("ps", "优选工具".to_owned()),
            ("ftp", "false".to_owned()),
            ("sql", "false".to_owned()),
            ("codeing", "utf8".to_owned()),
        ];
        let document = self.post("/site?action=AddSite", &fields)?;
        if document["siteStatus"].as_bool() != Some(true) {
            return Err(PanelError(format!(
                "宝塔建站失败：{}",
                document["msg"].as_str().unwrap_or("未知原因")
            )));
        }
        let id = document["siteId"]
            .as_u64()
            .ok_or_else(|| PanelError("宝塔没有返回网站编号".to_owned()))?;
        if let Some(proxy) = proxy {
            let fields = [
                ("proxyname", "youxuan".to_owned()),
                ("sitename", domain.to_owned()),
                ("proxydir", "/".to_owned()),
                ("proxysite", proxy.to_owned()),
                ("todomain", "$host".to_owned()),
                ("type", "1".to_owned()),
                ("cache", "0".to_owned()),
                ("cachetime", "1".to_owned()),
                ("subfilter", "[]".to_owned()),
                ("advanced", "0".to_owned()),
            ];
            self.post("/site?action=CreateProxy", &fields)?;
        }
        Ok(PanelSite {
            id,
            name: domain.to_owned(),
        })
    }

    fn enable_https(
        &self,
        site: &PanelSite,
        certificate: &OriginCertificate,
    ) -> Result<(), PanelError> {
        let fields = [
            ("type", "1".to_owned()),
            ("siteName", site.name.clone()),
            ("key", certificate.private_key.clone()),
            ("csr", certificate.certificate.clone()),
        ];
        self.post("/site?action=SetSSL", &fields)?;
        Ok(())
    }

    fn delete_site(&self, site: &PanelSite) -> Result<(), PanelError> {
        // path=1 连网站目录一起删:目录是建站时工具自己建的
        let fields = [
            ("id", site.id.to_string()),
            ("webname", site.name.clone()),
            ("path", "1".to_owned()),
        ];
        self.post("/site?action=DeleteSite", &fields)?;
        Ok(())
    }

    fn add_domain(&self, site: &PanelSite, domain: &str) -> Result<(), PanelError> {
        let fields = [
            ("id", site.id.to_string()),
            ("webname", site.name.clone()),
            ("domain", format!("{domain}:80")),
        ];
        let document = self.post("/site?action=AddDomain", &fields)?;
        let failed = document["domains"].as_array().and_then(|domains| {
            domains
                .iter()
                .find(|item| item["status"].as_bool() != Some(true))
        });
        if let Some(item) = failed {
            return Err(PanelError(format!(
                "宝塔：{}",
                item["msg"].as_str().unwrap_or("加不上")
            )));
        }
        Ok(())
    }
}
