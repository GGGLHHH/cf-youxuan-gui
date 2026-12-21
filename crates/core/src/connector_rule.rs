/// 工具加的 Cloud Connector 规则,描述以它开头。
const CONNECTOR_PREFIX: &str = "优选工具 ";

/// 一条 Cloud Connector 规则。这个接口是整份覆盖的,别人的规则要原样带回去,所以留着读到的原文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorRule {
    pub expression: String,
    pub description: String,
    /// 转去的 R2 域名。
    pub origin: Option<String>,
    /// 从 Cloudflare 读到的 JSON 原文;工具新建的规则没有。
    pub original: Option<String>,
}

impl ConnectorRule {
    /// 把 `host` 的请求转给绑在 R2 上的 `origin`;给了 `path` 就只转这一个文件(演练用)。
    #[must_use]
    pub fn to_bucket(host: &str, origin: &str, path: Option<&str>) -> Self {
        let expression = match path {
            Some(path) => {
                let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
                format!("(http.host eq \"{host}\" and http.request.uri.path eq \"{escaped}\")")
            }
            None => format!("(http.host eq \"{host}\")"),
        };
        Self {
            expression,
            description: format!("{CONNECTOR_PREFIX}{host}"),
            origin: Some(origin.to_owned()),
            original: None,
        }
    }

    /// 规则里点名了 `host`。
    #[must_use]
    pub fn mentions(&self, host: &str) -> bool {
        self.expression.contains(&format!("\"{host}\""))
    }

    /// 是工具为 `host` 加的。
    #[must_use]
    pub fn is_ours_for(&self, host: &str) -> bool {
        self.description == format!("{CONNECTOR_PREFIX}{host}")
    }
}
