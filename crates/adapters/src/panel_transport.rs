use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ureq::Agent;
use ureq::tls::TlsConfig;
use yx_core::PanelError;

use crate::doh_network::DohNetwork;
use crate::ssh_session::SshSession;

/// 怎么到达面板:SSH 到服务器上在本机调,或者直接连面板地址。
pub enum PanelTransport {
    Ssh(SshSession),
    Direct { base_url: String, agent: Agent },
}

/// 直接连面板时的一次请求内容。
pub enum DirectBody<'a> {
    None,
    Form(&'a [(String, String)]),
    Json(&'a str),
}

impl PanelTransport {
    /// 只留协议、主机和端口:安全入口那段路径不用于 API。
    #[must_use]
    pub fn direct(url: &str) -> Self {
        let with_scheme = if url.contains("://") {
            url.trim().to_owned()
        } else {
            format!("https://{}", url.trim())
        };
        let (scheme, rest) = with_scheme
            .split_once("://")
            .unwrap_or(("https", &with_scheme));
        let authority = rest.split('/').next().unwrap_or_default();
        // 面板默认是自签名证书,没法校验
        let tls = TlsConfig::builder().disable_verification(true).build();
        let agent: Agent = Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
        Self::Direct {
            base_url: format!("{scheme}://{authority}"),
            agent,
        }
    }

    /// 直接连面板发请求,返回响应原文。
    ///
    /// # Errors
    /// 连不上,或面板拒绝(密钥、白名单)。
    pub fn send_direct(
        agent: &Agent,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: &DirectBody<'_>,
        panel: &str,
    ) -> Result<String, PanelError> {
        let result = match (method, body) {
            ("GET", _) => {
                let mut request = agent.get(url);
                for (name, value) in headers {
                    request = request.header(*name, value);
                }
                request.call()
            }
            (_, DirectBody::Form(fields)) => {
                let mut request = agent.post(url);
                for (name, value) in headers {
                    request = request.header(*name, value);
                }
                request.send_form(
                    fields
                        .iter()
                        .map(|(key, value)| (key.as_str(), value.as_str())),
                )
            }
            (_, DirectBody::Json(json)) => {
                let mut request = agent.post(url).header("Content-Type", "application/json");
                for (name, value) in headers {
                    request = request.header(*name, value);
                }
                request.send(json.as_bytes())
            }
            (_, DirectBody::None) => {
                let mut request = agent.post(url);
                for (name, value) in headers {
                    request = request.header(*name, value);
                }
                request.send_empty()
            }
        };
        let mut response = result.map_err(|error| PanelError(format!("连不上{panel}:{error}")))?;
        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            let ip = DohNetwork::new()
                .public_ip()
                .unwrap_or_else(|| "查不到".to_owned());
            return Err(PanelError(format!(
                "{panel}拒绝了请求：检查 API 密钥，并把你现在的公网 IP {ip} 加到面板 API 的白名单里"
            )));
        }
        response
            .body_mut()
            .read_to_string()
            .map_err(|error| PanelError(format!("{panel}的返回读不了：{error}")))
    }
}

/// 现在的 Unix 时间(秒),面板签名要用。
#[must_use]
pub fn unix_seconds() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
        .to_string()
}

/// 解析面板的 JSON 返回。
///
/// # Errors
/// 不是 JSON。
pub fn parse_json(text: &str, panel: &str) -> Result<serde_json::Value, PanelError> {
    serde_json::from_str(text).map_err(|_| {
        PanelError(format!(
            "{panel}返回了看不懂的内容，请检查面板地址和 API 设置"
        ))
    })
}
