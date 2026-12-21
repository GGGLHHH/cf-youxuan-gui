use std::error::Error;
use std::fmt;

use crate::bucket_domain::BucketDomain;
use crate::connector_rule::ConnectorRule;
use crate::custom_hostname::{CustomHostname, FallbackOrigin};
use crate::dns_record::DnsRecord;
use crate::origin_certificate::OriginCertificate;
use crate::waf_rule::{Ruleset, WafRule};
use crate::zone::Zone;

/// Cloudflare 的报错。`status` 是 HTTP 状态码,没连上时为 `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudflareError {
    pub message: String,
    pub status: Option<u16>,
}

impl CloudflareError {
    #[must_use]
    pub fn new(message: &str, status: Option<u16>) -> Self {
        Self {
            message: message.to_owned(),
            status,
        }
    }

    /// 请求本身有问题(权限、参数),重试也没用。
    #[must_use]
    pub fn is_rejected(&self) -> bool {
        self.status
            .is_some_and(|status| (400..500).contains(&status))
    }

    #[must_use]
    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }
}

impl fmt::Display for CloudflareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for CloudflareError {}

/// 用到的 Cloudflare 接口。
pub trait CloudflareApi {
    fn zones(&self) -> Result<Vec<Zone>, CloudflareError>;
    /// 让 Cloudflare 马上再查一次 NS(区域还没生效时)。
    fn request_activation_check(&self, zone: &Zone) -> Result<(), CloudflareError>;
    fn ssl_mode(&self, zone: &Zone) -> Result<String, CloudflareError>;
    fn set_ssl_mode(&self, zone: &Zone, mode: &str) -> Result<(), CloudflareError>;

    /// 名字完全等于 `name` 的记录。
    fn records(&self, zone: &Zone, name: &str) -> Result<Vec<DnsRecord>, CloudflareError>;
    /// 指向 `target` 的所有 CNAME。
    fn cnames_to(&self, zone: &Zone, target: &str) -> Result<Vec<DnsRecord>, CloudflareError>;
    /// 一次请求里先删后加,中间不会出现没有解析的空档。
    fn swap_records(
        &self,
        zone: &Zone,
        delete: &[DnsRecord],
        add: &[DnsRecord],
    ) -> Result<(), CloudflareError>;

    fn fallback_origin(&self, zone: &Zone) -> Result<Option<FallbackOrigin>, CloudflareError>;
    fn set_fallback_origin(&self, zone: &Zone, origin: &str) -> Result<(), CloudflareError>;
    fn delete_fallback_origin(&self, zone: &Zone) -> Result<(), CloudflareError>;
    fn custom_hostnames(&self, zone: &Zone) -> Result<Vec<CustomHostname>, CloudflareError>;
    fn custom_hostname(
        &self,
        zone: &Zone,
        host: &str,
    ) -> Result<Option<CustomHostname>, CloudflareError>;
    fn add_custom_hostname(
        &self,
        zone: &Zone,
        host: &str,
        origin: &str,
    ) -> Result<CustomHostname, CloudflareError>;
    fn set_custom_hostname_origin(
        &self,
        zone: &Zone,
        hostname_id: &str,
        origin: &str,
    ) -> Result<(), CloudflareError>;
    fn delete_custom_hostname(&self, zone: &Zone, hostname_id: &str)
    -> Result<(), CloudflareError>;
    /// 证书验证委托(DCV delegation)用的 uuid。
    fn dcv_delegation_uuid(&self, zone: &Zone) -> Result<String, CloudflareError>;
    /// 给 `hostnames` 签一张源服务器证书(私钥在本机生成)。
    fn create_origin_certificate(
        &self,
        zone: &Zone,
        hostnames: &[String],
    ) -> Result<OriginCertificate, CloudflareError>;

    fn revoke_origin_certificate(&self, id: &str) -> Result<(), CloudflareError>;

    fn firewall_rules(&self, zone: &Zone) -> Result<Option<Ruleset>, CloudflareError>;
    fn add_firewall_rule(
        &self,
        zone: &Zone,
        ruleset_id: &str,
        rule: &WafRule,
    ) -> Result<(), CloudflareError>;
    fn delete_firewall_rule(
        &self,
        zone: &Zone,
        ruleset_id: &str,
        rule_id: &str,
    ) -> Result<(), CloudflareError>;
    fn connector_rules(&self, zone: &Zone) -> Result<Vec<ConnectorRule>, CloudflareError>;
    /// 整份覆盖:传进来的必须包含所有要保留的规则。
    fn set_connector_rules(
        &self,
        zone: &Zone,
        rules: &[ConnectorRule],
    ) -> Result<(), CloudflareError>;

    fn buckets(&self, account_id: &str) -> Result<Vec<String>, CloudflareError>;
    fn bucket_domains(
        &self,
        account_id: &str,
        bucket: &str,
    ) -> Result<Vec<BucketDomain>, CloudflareError>;
    /// 桶里随便一个文件的名字(认配置时拿来当演练文件);空桶返回 `None`。
    fn sample_object(
        &self,
        account_id: &str,
        bucket: &str,
    ) -> Result<Option<String>, CloudflareError>;
    /// 往桶里放一个小文本文件(演练用)。
    fn put_object(
        &self,
        account_id: &str,
        bucket: &str,
        key: &str,
        body: &str,
    ) -> Result<(), CloudflareError>;
    fn delete_object(
        &self,
        account_id: &str,
        bucket: &str,
        key: &str,
    ) -> Result<(), CloudflareError>;
    fn bind_bucket(&self, zone: &Zone, bucket: &str, domain: &str) -> Result<(), CloudflareError>;
    fn unbind_bucket(
        &self,
        account_id: &str,
        bucket: &str,
        domain: &str,
    ) -> Result<(), CloudflareError>;
}
