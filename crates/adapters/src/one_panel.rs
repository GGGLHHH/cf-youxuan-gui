use serde_json::{Value, json};
use std::thread;
use std::time::Duration;

use yx_core::{OriginCertificate, Panel, PanelError, PanelSite};

use crate::doh_network::DohNetwork;
use crate::hex;
use crate::panel_transport::{DirectBody, PanelTransport, parse_json, unix_seconds};
use crate::ssh_session::SshSession;

const NAME: &str = "1Panel";
/// 和 1Panel 界面默认的加密套件一致。
const TLS_CIPHERS: &str = "ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:DHE-RSA-AES256-GCM-SHA384:DHE-RSA-AES128-GCM-SHA256:ECDHE-RSA-AES256-SHA384:ECDHE-RSA-AES128-SHA256:!aNULL:!eNULL:!EXPORT:!DSS:!DES:!RC4:!3DES:!MD5:!PSK:!KRB5:!SRP:!CAMELLIA:!SEED";

/// 1Panel v2。经 SSH 时走服务器上的 agent.sock,不用密钥;直接连时签名 `md5("1panel" + 密钥 + 时间)`。
pub struct OnePanel {
    transport: PanelTransport,
    url: String,
    api_key: String,
}

impl OnePanel {
    /// # Errors
    /// 服务器上没有 1Panel v2。
    pub fn try_new_over_ssh(ssh: SshSession) -> Result<Self, PanelError> {
        if ssh.read("/etc/1panel/.1panel").is_none() {
            return Err(PanelError(
                "这台服务器上没找到 1Panel v2（v1 请改用直接连面板地址）".to_owned(),
            ));
        }
        Ok(Self {
            transport: PanelTransport::Ssh(ssh),
            url: "http://localhost".to_owned(),
            api_key: String::new(),
        })
    }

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
            api_key: api_key.trim().to_owned(),
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, PanelError> {
        let url = format!("{}/api/v2{path}", self.url);
        let text = match &self.transport {
            PanelTransport::Ssh(ssh) => {
                let mut options = vec![
                    (
                        "unix-socket".to_owned(),
                        "/etc/1panel/agent.sock".to_owned(),
                    ),
                    ("request".to_owned(), method.to_owned()),
                ];
                if let Some(body) = body {
                    options.push((
                        "header".to_owned(),
                        "Content-Type: application/json".to_owned(),
                    ));
                    options.push(("data-raw".to_owned(), body.to_string()));
                }
                ssh.curl(&url, &options).map_err(PanelError)?
            }
            PanelTransport::Direct { agent, .. } => {
                let now = unix_seconds();
                let token = hex::md5(&format!("1panel{}{now}", self.api_key));
                let headers = [("1Panel-Token", token), ("1Panel-Timestamp", now)];
                let json = body.map(Value::to_string);
                let payload = json.as_deref().map_or(DirectBody::None, DirectBody::Json);
                PanelTransport::send_direct(agent, method, &url, &headers, &payload, NAME)?
            }
        };
        let mut document = parse_json(&text, NAME)?;
        if document["code"].as_u64() != Some(200) {
            let message = document["message"]
                .as_str()
                .map_or_else(|| document["code"].to_string(), str::to_owned);
            if message.contains("API access disabled") || document["code"].as_u64() == Some(401) {
                let ip = DohNetwork::new()
                    .public_ip()
                    .unwrap_or_else(|| "查不到".to_owned());
                return Err(PanelError(format!(
                    "1Panel 拒绝访问：API 密钥不对、已停用或已过期，或本机 IP {ip} 不在白名单"
                )));
            }
            return Err(PanelError(format!("1Panel：{message}")));
        }
        Ok(document["data"].take())
    }
}

impl Panel for OnePanel {
    fn name(&self) -> &str {
        NAME
    }

    fn sites(&self) -> Result<Vec<PanelSite>, PanelError> {
        let query = json!({"page": 1, "pageSize": 1000, "name": "", "orderBy": "created_at", "order": "null", "websiteGroupId": 0});
        let data = self.call("POST", "/websites/search", Some(&query))?;
        Ok(data["items"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some(PanelSite {
                            id: row["id"].as_u64()?,
                            name: row["primaryDomain"].as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn domains(&self, site: &PanelSite) -> Result<Vec<String>, PanelError> {
        let data = self.call("GET", &format!("/websites/domains/{}", site.id), None)?;
        Ok(data
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["domain"].as_str())
                    .map(str::to_lowercase)
                    .collect()
            })
            .unwrap_or_default())
    }

    fn create_site(&self, domain: &str, proxy: Option<&str>) -> Result<PanelSite, PanelError> {
        let groups = self.call("POST", "/groups/search", Some(&json!({"type": "website"})))?;
        let group = groups
            .as_array()
            .and_then(|groups| {
                groups
                    .iter()
                    .find(|group| group["isDefault"].as_bool() == Some(true))
                    .or_else(|| groups.first())
            })
            .and_then(|group| group["id"].as_u64())
            .ok_or_else(|| PanelError("1Panel 里没有网站分组".to_owned()))?;
        let kind = if proxy.is_some() { "proxy" } else { "static" };
        let body = json!({
            "type": kind,
            "alias": domain, "remark": "优选工具", "webSiteGroupID": group,
            "domains": [{"domain": domain, "port": 80, "ssl": false}],
            "appType": "installed", "appInstallID": 0, "appID": 0, "runtimeID": 0,
            "IPV6": false, "proxy": proxy.unwrap_or_default(), "proxyType": "tcp", "taskID": unix_seconds(),
        });
        self.call("POST", "/websites", Some(&body))?;
        // 建站是异步任务:等它出现在网站列表里
        for _ in 0..30 {
            if let Some(site) = self.sites()?.into_iter().find(|site| site.name == domain) {
                return Ok(site);
            }
            thread::sleep(Duration::from_secs(1));
        }
        Err(PanelError(format!(
            "1Panel 接受了建站请求，但 30 秒后网站列表里还没有 {domain}，请到面板查看任务日志"
        )))
    }

    fn enable_https(
        &self,
        site: &PanelSite,
        certificate: &OriginCertificate,
    ) -> Result<(), PanelError> {
        let body = json!({
            "websiteId": site.id, "enable": true, "type": "manual", "importType": "paste",
            "privateKey": certificate.private_key, "certificate": certificate.certificate,
            "httpConfig": "HTTPAlso", "SSLProtocol": ["TLSv1.3", "TLSv1.2"], "algorithm": TLS_CIPHERS,
            "hsts": false, "http3": false,
        });
        self.call("POST", &format!("/websites/{}/https", site.id), Some(&body))?;
        Ok(())
    }

    fn delete_site(&self, site: &PanelSite) -> Result<(), PanelError> {
        let body =
            json!({"id": site.id, "deleteApp": false, "deleteBackup": false, "forceDelete": false});
        self.call("POST", "/websites/del", Some(&body))?;
        Ok(())
    }

    fn add_domain(&self, site: &PanelSite, domain: &str) -> Result<(), PanelError> {
        let body = json!({
            "websiteID": site.id,
            "domains": [{"domain": domain, "port": 80, "ssl": false, "allowFirewall": false}],
        });
        self.call("POST", "/websites/domains", Some(&body))?;
        Ok(())
    }
}
