use std::fmt::Write as _;
use std::thread;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use serde_json::{Value, json};
use ureq::Agent;
use yx_core::{
    BucketDomain, CloudflareApi, CloudflareError, ConnectorRule, CustomHostname, DnsRecord,
    FallbackOrigin, OriginCertificate, OwnershipCheck, RecordType, Ruleset, WafRule, Zone,
};

const API: &str = "https://api.cloudflare.com/client/v4";

/// 权限不够时告诉用户令牌缺哪一项。按顺序匹配路径里的片段。
const PERMISSIONS: [(&str, &str); 8] = [
    ("/dns_records", "DNS 和区域 → DNS → 编辑"),
    ("/custom_hostnames", "Cache 和性能 → SSL 和证书 → 编辑"),
    ("/certificates", "Cache 和性能 → SSL 和证书 → 编辑"),
    ("/cloud_connector", "开发人员平台 → Cloud Connector → 编辑"),
    ("/rulesets", "应用安全性 → 区域 WAF → 编辑"),
    ("/settings", "DNS 和区域 → 区域设置 → 编辑"),
    ("/r2/", "Account 策略 → Workers R2 存储 → 编辑"),
    ("/zones", "DNS 和区域 → 区域 → 读取"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// Cloudflare 接口的 HTTP 客户端。
#[derive(Clone, Debug)]
pub struct CloudflareClient {
    agent: Agent,
    token: String,
}

impl CloudflareClient {
    #[must_use]
    pub fn new(token: &str) -> Self {
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(40)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            token: token.trim().to_owned(),
        }
    }

    fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<(u16, Value), CloudflareError> {
        let mut url = format!("{API}{path}");
        for (index, (key, value)) in query.iter().enumerate() {
            let separator = if index == 0 { '?' } else { '&' };
            url.push(separator);
            url.push_str(key);
            url.push('=');
            url.push_str(&utf8_percent_encode(value, NON_ALPHANUMERIC).to_string());
        }
        let authorization = format!("Bearer {}", self.token);
        for attempt in 0..3 {
            let empty = json!({});
            let payload = body.unwrap_or(&empty);
            let result = match method {
                Method::Get => self
                    .agent
                    .get(&url)
                    .header("Authorization", &authorization)
                    .call(),
                Method::Delete => self
                    .agent
                    .delete(&url)
                    .header("Authorization", &authorization)
                    .call(),
                Method::Post => self
                    .agent
                    .post(&url)
                    .header("Authorization", &authorization)
                    .send_json(payload),
                Method::Put => self
                    .agent
                    .put(&url)
                    .header("Authorization", &authorization)
                    .send_json(payload),
                Method::Patch => self
                    .agent
                    .patch(&url)
                    .header("Authorization", &authorization)
                    .send_json(payload),
            };
            let mut response = match result {
                Ok(response) => response,
                // 只有读请求能放心重发;写请求可能已经生效
                Err(error) if method == Method::Get && attempt < 2 => {
                    let _ = error;
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
                Err(error) => {
                    return Err(CloudflareError::new(
                        &format!("连不上 Cloudflare:{error}"),
                        None,
                    ));
                }
            };
            let status = response.status().as_u16();
            if status == 429 && attempt < 2 {
                thread::sleep(Duration::from_secs(10));
                continue;
            }
            let document: Value = response.body_mut().read_json().unwrap_or_else(
                |_| json!({"success": false, "errors": [{"message": "返回了看不懂的内容"}]}),
            );
            return Ok((status, document));
        }
        Err(CloudflareError::new(
            "Cloudflare 限流，请过几分钟再试",
            Some(429),
        ))
    }

    fn full(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, CloudflareError> {
        let (status, document) = self.send(method, path, query, body)?;
        if document["success"].as_bool() == Some(true) {
            return Ok(document);
        }
        let messages: Vec<String> = document["errors"]
            .as_array()
            .map(|errors| {
                errors
                    .iter()
                    .map(|error| error["message"].as_str().unwrap_or("未知错误").to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let mut text = if messages.is_empty() {
            format!("HTTP {status}")
        } else {
            messages.join(";")
        };
        let permission = PERMISSIONS.iter().find(|(part, _)| path.contains(part));
        if let Some((_, permission)) = permission
            && (status == 401 || status == 403)
        {
            let _ = write!(text, "（令牌可能缺权限：{permission}）");
        }
        Err(CloudflareError::new(&text, Some(status)))
    }

    fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, CloudflareError> {
        Ok(self.full(method, path, &[], body)?["result"].take())
    }

    fn pages(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>, CloudflareError> {
        let mut items = Vec::new();
        let mut page = 1_u32;
        loop {
            let page_text = page.to_string();
            let mut paged: Vec<(&str, &str)> = query.to_vec();
            paged.push(("page", &page_text));
            paged.push(("per_page", "50"));
            let mut document = self.full(Method::Get, path, &paged, None)?;
            let chunk = match document["result"].take() {
                Value::Array(chunk) => chunk,
                _ => Vec::new(),
            };
            let total = document["result_info"]["total_pages"].as_u64().unwrap_or(1);
            let done = chunk.is_empty() || u64::from(page) >= total;
            items.extend(chunk);
            if done {
                return Ok(items);
            }
            page += 1;
        }
    }

    /// 读一个可能不存在的东西;404 返回 `None`。
    fn optional(&self, path: &str) -> Result<Option<Value>, CloudflareError> {
        match self.call(Method::Get, path, None) {
            Ok(Value::Null) => Ok(None),
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn record_from(value: &Value) -> DnsRecord {
    let kind: RecordType = value["type"]
        .as_str()
        .unwrap_or_default()
        .parse()
        .unwrap_or(RecordType::Txt);
    DnsRecord {
        id: value["id"].as_str().map(str::to_owned),
        kind,
        name: text(&value["name"]),
        content: text(&value["content"]),
        proxied: value["proxied"].as_bool().unwrap_or(false),
        ttl: value["ttl"]
            .as_u64()
            .and_then(|ttl| u32::try_from(ttl).ok())
            .unwrap_or(1),
        comment: value["comment"].as_str().map(str::to_owned),
    }
}

fn record_body(record: &DnsRecord) -> Value {
    let mut body = json!({
        "type": record.kind.as_str(),
        "name": record.name,
        "content": record.content,
        "proxied": record.proxied,
        "ttl": record.ttl,
    });
    if let Some(comment) = &record.comment {
        body["comment"] = json!(comment);
    }
    body
}

fn hostname_from(value: &Value) -> CustomHostname {
    let owner = &value["ownership_verification"];
    let ownership = owner["name"].as_str().map(|name| OwnershipCheck {
        name: name.to_owned(),
        value: text(&owner["value"]),
    });
    CustomHostname {
        id: text(&value["id"]),
        hostname: text(&value["hostname"]),
        origin: value["custom_origin_server"].as_str().map(str::to_owned),
        status: text(&value["status"]),
        ssl_status: text(&value["ssl"]["status"]),
        ownership,
    }
}

fn waf_rule_from(value: &Value) -> WafRule {
    WafRule {
        id: value["id"].as_str().map(str::to_owned),
        action: text(&value["action"]),
        action_parameters: value.get("action_parameters").map(Value::to_string),
        enabled: value["enabled"].as_bool().unwrap_or(true),
        expression: text(&value["expression"]),
        description: text(&value["description"]),
    }
}

fn connector_from(value: &Value) -> ConnectorRule {
    ConnectorRule {
        expression: text(&value["expression"]),
        description: text(&value["description"]),
        origin: value["parameters"]["host"].as_str().map(str::to_owned),
        original: Some(value.to_string()),
    }
}

fn connector_body(rule: &ConnectorRule) -> Value {
    if let Some(original) = &rule.original
        && let Ok(value) = serde_json::from_str::<Value>(original)
    {
        return value;
    }
    json!({
        "enabled": true,
        "expression": rule.expression,
        "provider": "cloudflare_r2",
        "description": rule.description,
        "parameters": {"host": rule.origin},
    })
}

/// 令牌的一项权限检查结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenPermission {
    /// 后台创建令牌时的名称,如「DNS」。
    pub name: &'static str,
    /// 后台里所在的分组,如「DNS 和区域」。
    pub group: &'static str,
    /// 网页、视频都要,还是只有视频要。
    pub needed_for: Need,
    pub grant: Grant,
}

/// 哪类域名要这项权限。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Always,
    MediaOnly,
}

/// 有没有这项权限。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    Yes,
    No,
    /// 没法判断(网络问题等)。
    Unknown,
}

/// 检查一项权限要发的请求。
struct PermissionProbe {
    name: &'static str,
    group: &'static str,
    needed_for: Need,
    method: Method,
    path: String,
    body: Option<Value>,
}

impl PermissionProbe {
    fn new(
        name: &'static str,
        group: &'static str,
        needed_for: Need,
        method: Method,
        path: String,
    ) -> Self {
        Self {
            name,
            group,
            needed_for,
            method,
            path,
            body: None,
        }
    }

    fn with_body(self, body: Value) -> Self {
        Self {
            body: Some(body),
            ..self
        }
    }
}

/// 不存在的资源 id:拿它去删,有权限会说「不存在」,没权限会说认证失败,什么都不会改。
const NO_SUCH_ID: &str = "00000000000000000000000000000000";
/// 自定义主机名的 id 是 UUID 格式,用别的格式会先报「方法不允许」。
const NO_SUCH_UUID: &str = "00000000-0000-0000-0000-000000000000";

impl CloudflareClient {
    /// 逐项检查令牌在 `zone` 上的权限。只发读请求和必然失败的写请求(删不存在的东西、填不合法的值),不改任何设置。
    #[must_use]
    pub fn check_permissions(&self, zone: &Zone) -> Vec<TokenPermission> {
        let zone_path = format!("/zones/{}", zone.id);
        let account_path = format!("/accounts/{}", zone.account_id);
        let probes = [
            PermissionProbe::new(
                "DNS",
                "DNS 和区域",
                Need::Always,
                Method::Delete,
                format!("{zone_path}/dns_records/{NO_SUCH_ID}"),
            ),
            PermissionProbe::new(
                "区域设置",
                "DNS 和区域",
                Need::Always,
                Method::Patch,
                format!("{zone_path}/settings/ssl"),
            )
            .with_body(json!({"value": "yx-permission-check"})),
            PermissionProbe::new(
                "SSL 和证书",
                "Cache 和性能",
                Need::Always,
                Method::Delete,
                format!("{zone_path}/custom_hostnames/{NO_SUCH_UUID}"),
            ),
            PermissionProbe::new(
                "区域 WAF",
                "应用安全性",
                Need::MediaOnly,
                Method::Delete,
                format!("{zone_path}/rulesets/{NO_SUCH_ID}/rules/{NO_SUCH_ID}"),
            ),
            PermissionProbe::new(
                "Cloud Connector",
                "开发人员平台",
                Need::MediaOnly,
                Method::Get,
                format!("{zone_path}/cloud_connector/rules"),
            ),
            PermissionProbe::new(
                "Workers R2 存储",
                "开发人员平台",
                Need::MediaOnly,
                Method::Delete,
                format!(
                    "{account_path}/r2/buckets/yx-permission-check/domains/custom/check.invalid"
                ),
            ),
        ];
        let mut found = vec![TokenPermission {
            name: "区域",
            group: "DNS 和区域",
            needed_for: Need::Always,
            grant: Grant::Yes,
        }];
        for probe in probes {
            let grant = match self.send(probe.method, &probe.path, &[], probe.body.as_ref()) {
                Ok((status, document)) => grant_of(status, &document),
                Err(_) => Grant::Unknown,
            };
            found.push(TokenPermission {
                name: probe.name,
                group: probe.group,
                needed_for: probe.needed_for,
                grant,
            });
        }
        found
    }
}

/// 认证类的报错(10000 认证错误、9109 无权访问、10405 这种令牌不能用这个方法)说明没有权限;其余说明过了权限这一关。
fn grant_of(status: u16, document: &Value) -> Grant {
    let codes: Vec<u64> = document["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .filter_map(|error| error["code"].as_u64())
                .collect()
        })
        .unwrap_or_default();
    let denied = status == 401 || codes.iter().any(|code| [10000, 9109, 10405].contains(code));
    if denied {
        Grant::No
    } else if status >= 500 {
        Grant::Unknown
    } else {
        Grant::Yes
    }
}

impl CloudflareApi for CloudflareClient {
    fn zones(&self) -> Result<Vec<Zone>, CloudflareError> {
        Ok(self
            .pages("/zones", &[])?
            .iter()
            .map(|zone| Zone {
                id: text(&zone["id"]),
                name: text(&zone["name"]),
                account_id: text(&zone["account"]["id"]),
                status: text(&zone["status"]),
            })
            .collect())
    }

    fn request_activation_check(&self, zone: &Zone) -> Result<(), CloudflareError> {
        self.call(
            Method::Put,
            &format!("/zones/{}/activation_check", zone.id),
            None,
        )?;
        Ok(())
    }

    fn ssl_mode(&self, zone: &Zone) -> Result<String, CloudflareError> {
        Ok(text(
            &self.call(
                Method::Get,
                &format!("/zones/{}/settings/ssl", zone.id),
                None,
            )?["value"],
        ))
    }

    fn set_ssl_mode(&self, zone: &Zone, mode: &str) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/settings/ssl", zone.id);
        self.call(Method::Patch, &path, Some(&json!({"value": mode})))?;
        Ok(())
    }

    fn records(&self, zone: &Zone, name: &str) -> Result<Vec<DnsRecord>, CloudflareError> {
        let path = format!("/zones/{}/dns_records", zone.id);
        Ok(self
            .pages(&path, &[("name", name)])?
            .iter()
            .map(record_from)
            .filter(|record| record.name == name)
            .collect())
    }

    fn cnames_to(&self, zone: &Zone, target: &str) -> Result<Vec<DnsRecord>, CloudflareError> {
        let path = format!("/zones/{}/dns_records", zone.id);
        Ok(self
            .pages(&path, &[("type", "CNAME"), ("content", target)])?
            .iter()
            .map(record_from)
            .filter(|record| record.content == target)
            .collect())
    }

    fn swap_records(
        &self,
        zone: &Zone,
        delete: &[DnsRecord],
        add: &[DnsRecord],
    ) -> Result<(), CloudflareError> {
        let deletes: Vec<Value> = delete
            .iter()
            .filter_map(|record| record.id.as_ref())
            .map(|id| json!({"id": id}))
            .collect();
        let posts: Vec<Value> = add.iter().map(record_body).collect();
        let path = format!("/zones/{}/dns_records/batch", zone.id);
        self.call(
            Method::Post,
            &path,
            Some(&json!({"deletes": deletes, "posts": posts})),
        )?;
        Ok(())
    }

    fn fallback_origin(&self, zone: &Zone) -> Result<Option<FallbackOrigin>, CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames/fallback_origin", zone.id);
        Ok(self.optional(&path)?.and_then(|value| {
            value["origin"].as_str().map(|origin| FallbackOrigin {
                origin: origin.to_owned(),
                status: text(&value["status"]),
            })
        }))
    }

    fn set_fallback_origin(&self, zone: &Zone, origin: &str) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames/fallback_origin", zone.id);
        self.call(Method::Put, &path, Some(&json!({"origin": origin})))?;
        Ok(())
    }

    fn delete_fallback_origin(&self, zone: &Zone) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames/fallback_origin", zone.id);
        self.call(Method::Delete, &path, None)?;
        Ok(())
    }

    fn custom_hostnames(&self, zone: &Zone) -> Result<Vec<CustomHostname>, CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames", zone.id);
        Ok(self.pages(&path, &[])?.iter().map(hostname_from).collect())
    }

    fn custom_hostname(
        &self,
        zone: &Zone,
        host: &str,
    ) -> Result<Option<CustomHostname>, CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames", zone.id);
        Ok(self
            .pages(&path, &[("hostname", host)])?
            .iter()
            .map(hostname_from)
            .find(|found| found.hostname == host))
    }

    fn add_custom_hostname(
        &self,
        zone: &Zone,
        host: &str,
        origin: &str,
    ) -> Result<CustomHostname, CloudflareError> {
        let body = json!({
            "hostname": host,
            "custom_origin_server": origin,
            "ssl": {"method": "txt", "type": "dv", "settings": {"min_tls_version": "1.2"}},
        });
        let path = format!("/zones/{}/custom_hostnames", zone.id);
        Ok(hostname_from(&self.call(
            Method::Post,
            &path,
            Some(&body),
        )?))
    }

    fn set_custom_hostname_origin(
        &self,
        zone: &Zone,
        hostname_id: &str,
        origin: &str,
    ) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames/{hostname_id}", zone.id);
        self.call(
            Method::Patch,
            &path,
            Some(&json!({"custom_origin_server": origin})),
        )?;
        Ok(())
    }

    fn delete_custom_hostname(
        &self,
        zone: &Zone,
        hostname_id: &str,
    ) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/custom_hostnames/{hostname_id}", zone.id);
        self.call(Method::Delete, &path, None)?;
        Ok(())
    }

    fn dcv_delegation_uuid(&self, zone: &Zone) -> Result<String, CloudflareError> {
        let path = format!("/zones/{}/dcv_delegation/uuid", zone.id);
        Ok(text(&self.call(Method::Get, &path, None)?["uuid"]))
    }

    fn create_origin_certificate(
        &self,
        _zone: &Zone,
        hostnames: &[String],
    ) -> Result<OriginCertificate, CloudflareError> {
        let failed =
            |error: rcgen::Error| CloudflareError::new(&format!("生成证书私钥失败：{error}"), None);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(failed)?;
        let mut params = CertificateParams::new(hostnames.to_vec()).map_err(failed)?;
        params.distinguished_name.push(
            DnType::CommonName,
            hostnames.first().cloned().unwrap_or_default(),
        );
        let csr = params
            .serialize_request(&key)
            .map_err(failed)?
            .pem()
            .map_err(failed)?;
        // 15 年:到期前都不用管
        let body = json!({"hostnames": hostnames, "requested_validity": 5475, "request_type": "origin-ecc", "csr": csr});
        let result = self.call(Method::Post, "/certificates", Some(&body))?;
        Ok(OriginCertificate {
            id: text(&result["id"]),
            certificate: text(&result["certificate"]),
            private_key: key.serialize_pem(),
        })
    }

    fn revoke_origin_certificate(&self, id: &str) -> Result<(), CloudflareError> {
        self.call(Method::Delete, &format!("/certificates/{id}"), None)?;
        Ok(())
    }

    fn firewall_rules(&self, zone: &Zone) -> Result<Option<Ruleset>, CloudflareError> {
        let path = format!(
            "/zones/{}/rulesets/phases/http_request_firewall_custom/entrypoint",
            zone.id
        );
        Ok(self.optional(&path)?.map(|value| Ruleset {
            id: text(&value["id"]),
            rules: value["rules"]
                .as_array()
                .map(|rules| rules.iter().map(waf_rule_from).collect())
                .unwrap_or_default(),
        }))
    }

    fn add_firewall_rule(
        &self,
        zone: &Zone,
        ruleset_id: &str,
        rule: &WafRule,
    ) -> Result<(), CloudflareError> {
        let mut body = json!({
            "action": rule.action,
            "enabled": rule.enabled,
            "expression": rule.expression,
            "description": rule.description,
        });
        if let Some(parameters) = &rule.action_parameters
            && let Ok(value) = serde_json::from_str::<Value>(parameters)
        {
            body["action_parameters"] = value;
        }
        let path = format!("/zones/{}/rulesets/{ruleset_id}/rules", zone.id);
        self.call(Method::Post, &path, Some(&body))?;
        Ok(())
    }

    fn delete_firewall_rule(
        &self,
        zone: &Zone,
        ruleset_id: &str,
        rule_id: &str,
    ) -> Result<(), CloudflareError> {
        let path = format!("/zones/{}/rulesets/{ruleset_id}/rules/{rule_id}", zone.id);
        self.call(Method::Delete, &path, None)?;
        Ok(())
    }

    fn connector_rules(&self, zone: &Zone) -> Result<Vec<ConnectorRule>, CloudflareError> {
        let path = format!("/zones/{}/cloud_connector/rules", zone.id);
        let result = match self.call(Method::Get, &path, None) {
            Ok(result) => result,
            // 区域还没有过任何 Cloud Connector 规则时,Cloudflare 回的是这个错误而不是空列表
            Err(error) if error.message.contains("could not find entrypoint ruleset") => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        Ok(result
            .as_array()
            .map(|rules| rules.iter().map(connector_from).collect())
            .unwrap_or_default())
    }

    fn set_connector_rules(
        &self,
        zone: &Zone,
        rules: &[ConnectorRule],
    ) -> Result<(), CloudflareError> {
        let body = Value::Array(rules.iter().map(connector_body).collect());
        let path = format!("/zones/{}/cloud_connector/rules", zone.id);
        self.call(Method::Put, &path, Some(&body))?;
        Ok(())
    }

    fn buckets(&self, account_id: &str) -> Result<Vec<String>, CloudflareError> {
        let path = format!("/accounts/{account_id}/r2/buckets");
        let mut document = self.full(Method::Get, &path, &[("per_page", "1000")], None)?;
        let result = document["result"].take();
        Ok(result["buckets"]
            .as_array()
            .map(|buckets| buckets.iter().map(|bucket| text(&bucket["name"])).collect())
            .unwrap_or_default())
    }

    fn bucket_domains(
        &self,
        account_id: &str,
        bucket: &str,
    ) -> Result<Vec<BucketDomain>, CloudflareError> {
        let path = format!("/accounts/{account_id}/r2/buckets/{bucket}/domains/custom");
        let result = self.call(Method::Get, &path, None)?;
        Ok(result["domains"]
            .as_array()
            .map(|domains| {
                domains
                    .iter()
                    .map(|domain| BucketDomain {
                        domain: text(&domain["domain"]),
                        statuses: domain["status"]
                            .as_object()
                            .map(|statuses| statuses.values().map(text).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn sample_object(
        &self,
        account_id: &str,
        bucket: &str,
    ) -> Result<Option<String>, CloudflareError> {
        let path = format!("/accounts/{account_id}/r2/buckets/{bucket}/objects");
        let mut document = self.full(Method::Get, &path, &[("per_page", "1")], None)?;
        let result = document["result"].take();
        Ok(result
            .as_array()
            .and_then(|objects| objects.first())
            .map(|object| text(&object["key"]))
            .filter(|key| !key.is_empty()))
    }

    fn put_object(
        &self,
        account_id: &str,
        bucket: &str,
        key: &str,
        body: &str,
    ) -> Result<(), CloudflareError> {
        let url = format!("{API}/accounts/{account_id}/r2/buckets/{bucket}/objects/{key}");
        let response = self
            .agent
            .put(&url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Content-Type", "text/plain")
            .send(body.as_bytes());
        match response {
            Ok(response) if response.status().is_success() => Ok(()),
            Ok(response) => Err(CloudflareError::new(
                &format!("往桶里放演练文件失败：HTTP {}", response.status().as_u16()),
                Some(response.status().as_u16()),
            )),
            Err(error) => Err(CloudflareError::new(
                &format!("往桶里放演练文件失败：{error}"),
                None,
            )),
        }
    }

    fn delete_object(
        &self,
        account_id: &str,
        bucket: &str,
        key: &str,
    ) -> Result<(), CloudflareError> {
        let path = format!("/accounts/{account_id}/r2/buckets/{bucket}/objects/{key}");
        self.full(Method::Delete, &path, &[], None)?;
        Ok(())
    }

    fn bind_bucket(&self, zone: &Zone, bucket: &str, domain: &str) -> Result<(), CloudflareError> {
        let path = format!(
            "/accounts/{}/r2/buckets/{bucket}/domains/custom",
            zone.account_id
        );
        let body = json!({"domain": domain, "zoneId": zone.id, "enabled": true, "minTLS": "1.2"});
        self.call(Method::Post, &path, Some(&body))?;
        Ok(())
    }

    fn unbind_bucket(
        &self,
        account_id: &str,
        bucket: &str,
        domain: &str,
    ) -> Result<(), CloudflareError> {
        let path = format!("/accounts/{account_id}/r2/buckets/{bucket}/domains/custom/{domain}");
        self.call(Method::Delete, &path, None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs};

    use super::*;

    fn text_of(value: &Value) -> String {
        text(value)
    }

    #[test]
    fn maps_records_both_ways() {
        let value = json!({"id": "r1", "type": "CNAME", "name": "www.example.com", "content": "cf.090227.xyz", "proxied": false, "ttl": 60, "comment": "优选工具"});
        let record = record_from(&value);
        assert_eq!(record.kind, RecordType::Cname);
        assert!(record.is_marked());
        let body = record_body(&record);
        assert_eq!(body["type"], "CNAME");
        assert_eq!(body["ttl"], 60);
        assert_eq!(body.get("id"), None);
    }

    #[test]
    fn keeps_other_connector_rules_verbatim() {
        let value = json!({"id": "x", "enabled": true, "expression": "(http.host eq \"a.example.com\")", "provider": "aws_s3", "description": "别人的", "parameters": {"host": "bucket.s3.amazonaws.com"}});
        let rule = connector_from(&value);
        assert_eq!(rule.origin.as_deref(), Some("bucket.s3.amazonaws.com"));
        assert_eq!(connector_body(&rule), value);
        let ours = ConnectorRule::to_bucket("m.example.com", "m-origin.example.com", None);
        assert_eq!(connector_body(&ours)["provider"], "cloudflare_r2");
        assert_eq!(
            connector_body(&ours)["parameters"]["host"],
            "m-origin.example.com"
        );
    }

    #[test]
    fn reads_custom_hostname_status_and_ownership() {
        let value = json!({"id": "h", "hostname": "www.example.com", "custom_origin_server": "origin.example.com", "status": "pending", "ssl": {"status": "pending_validation"}, "ownership_verification": {"type": "txt", "name": "_cf-custom-hostname.www.example.com", "value": "abc"}});
        let hostname = hostname_from(&value);
        assert!(!hostname.is_ready());
        assert_eq!(
            hostname.ownership.map(|owner| owner.value),
            Some("abc".to_owned())
        );
    }

    /// 用从真实账号只读拉下来的返回核对解析(数据不进代码库)。
    #[test]
    #[ignore = "要 YX_CF_FIXTURES 指向一份真实返回"]
    fn parses_real_responses() {
        let path = env::var("YX_CF_FIXTURES").expect("YX_CF_FIXTURES");
        let text = fs::read_to_string(path).expect("读得到");
        let all: Value = serde_json::from_str(&text).expect("是 JSON");
        let zones: Vec<Zone> = all["zones"]["result"]
            .as_array()
            .expect("有区域")
            .iter()
            .map(|zone| Zone {
                id: text_of(&zone["id"]),
                name: text_of(&zone["name"]),
                account_id: text_of(&zone["account"]["id"]),
                status: text_of(&zone["status"]),
            })
            .collect();
        assert!(zones.iter().all(|zone| !zone.account_id.is_empty()));
        assert_eq!(text_of(&all["ssl"]["result"]["value"]), "full");
        let video: Vec<DnsRecord> = all["records_video"]["result"]
            .as_array()
            .expect("记录")
            .iter()
            .map(record_from)
            .collect();
        assert!(
            video
                .iter()
                .any(|record| record.kind == RecordType::Cname && !record.proxied)
        );
        let origin: Vec<DnsRecord> = all["records_origin"]["result"]
            .as_array()
            .expect("记录")
            .iter()
            .map(record_from)
            .collect();
        assert!(origin.iter().all(|record| record.proxied));
        let hostnames: Vec<CustomHostname> = all["hostname"]["result"]
            .as_array()
            .expect("主机名")
            .iter()
            .map(hostname_from)
            .collect();
        assert!(
            hostnames
                .iter()
                .all(|found| found.is_ready() && found.origin.is_some())
        );
        assert!(!text_of(&all["fallback"]["result"]["origin"]).is_empty());
        assert!(!text_of(&all["dcv"]["result"]["uuid"]).is_empty());
        let rules: Vec<ConnectorRule> = all["connectors"]["result"]
            .as_array()
            .expect("规则")
            .iter()
            .map(connector_from)
            .collect();
        assert!(rules.iter().all(|rule| rule.origin.is_some()));
        for rule in &rules {
            let original: Value =
                serde_json::from_str(rule.original.as_deref().expect("有原文")).expect("JSON");
            assert_eq!(connector_body(rule), original);
        }
        let waf: Vec<WafRule> = all["waf"]["result"]["rules"]
            .as_array()
            .expect("WAF")
            .iter()
            .map(waf_rule_from)
            .collect();
        assert!(
            waf.iter()
                .all(|rule| rule.id.is_some() && !rule.expression.is_empty())
        );
        let domains = &all["domains"]["result"]["domains"];
        let statuses: Vec<String> = domains[0]["status"]
            .as_object()
            .expect("状态")
            .values()
            .map(text_of)
            .collect();
        assert!(!statuses.is_empty());
        println!(
            "zones={} video={video:?} hostnames={hostnames:?} rules={} waf={} statuses={statuses:?}",
            zones.len(),
            rules.len(),
            waf.len()
        );
    }
}
