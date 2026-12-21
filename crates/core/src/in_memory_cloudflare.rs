use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::bucket_domain::BucketDomain;
use crate::cloudflare_api::{CloudflareApi, CloudflareError};
use crate::connector_rule::ConnectorRule;
use crate::custom_hostname::{CustomHostname, FallbackOrigin};
use crate::dns_record::DnsRecord;
use crate::origin_certificate::OriginCertificate;
use crate::record_type::RecordType;
use crate::waf_rule::{Ruleset, WafRule};
use crate::zone::Zone;

/// R2 自定义域在 DNS 里留下的记录内容。
const R2_TARGET: &str = "public.r2.dev";

/// 存在内存里的 Cloudflare:只有一个账号,行为按真实接口简化(证书、绑定立即生效)。测试和试用时用。
#[derive(Debug, Default)]
pub struct InMemoryCloudflare {
    data: RefCell<Data>,
}

#[derive(Debug, Default)]
struct Data {
    zones: Vec<Zone>,
    ssl_modes: BTreeMap<String, String>,
    records: Vec<DnsRecord>,
    next_id: u64,
    fallback: Option<FallbackOrigin>,
    hostnames: Vec<CustomHostname>,
    ruleset: Option<Ruleset>,
    connectors: Vec<ConnectorRule>,
    buckets: BTreeMap<String, Vec<BucketDomain>>,
    /// (桶, 对象名) → 内容。
    objects: BTreeMap<(String, String), String>,
    /// 签过、还没吊销的源服务器证书编号。
    certificates: Vec<String>,
}

impl Data {
    fn new_id(&mut self) -> String {
        self.next_id += 1;
        format!("m{}", self.next_id)
    }

    fn insert_record(&mut self, record: &DnsRecord) {
        let id = self.new_id();
        self.records.push(DnsRecord {
            id: Some(id),
            ..record.clone()
        });
    }
}

impl InMemoryCloudflare {
    /// 还没吊销的源服务器证书(测试用)。
    #[must_use]
    pub fn certificates(&self) -> Vec<String> {
        self.data.borrow().certificates.clone()
    }

    /// 桶里所有对象名(测试用)。
    #[must_use]
    pub fn objects_in(&self, bucket: &str) -> Vec<String> {
        self.data
            .borrow()
            .objects
            .keys()
            .filter(|(found, _)| found == bucket)
            .map(|(_, key)| key.clone())
            .collect()
    }

    /// 一个区域,SSL 模式为 full。
    #[must_use]
    pub fn with_zone(zone: Zone) -> Self {
        let cloudflare = Self::default();
        {
            let mut data = cloudflare.data.borrow_mut();
            data.ssl_modes.insert(zone.id.clone(), "full".to_owned());
            data.zones.push(zone);
        }
        cloudflare
    }

    pub fn add_record(&self, record: &DnsRecord) {
        self.data.borrow_mut().insert_record(record);
    }

    pub fn add_bucket(&self, name: &str) {
        self.data
            .borrow_mut()
            .buckets
            .entry(name.to_owned())
            .or_default();
    }

    /// 不经过区域,直接把域名绑到桶上(像以前在后台手动绑的那样)。
    pub fn bind_bucket_for_test(&self, bucket: &str, domain: &str) {
        let zone = Zone {
            id: String::new(),
            name: String::new(),
            account_id: String::new(),
            status: "active".to_owned(),
        };
        let _ = self.bind_bucket(&zone, bucket, domain);
    }

    pub fn add_connector(&self, rule: ConnectorRule) {
        self.data.borrow_mut().connectors.push(rule);
    }

    pub fn add_custom_hostname_entry(&self, hostname: CustomHostname) {
        self.data.borrow_mut().hostnames.push(hostname);
    }

    pub fn set_ruleset(&self, ruleset: Ruleset) {
        self.data.borrow_mut().ruleset = Some(ruleset);
    }

    /// 所有记录的 (类型, 内容, 是否橙云),按名字筛选。
    #[must_use]
    pub fn lines(&self, name: &str) -> Vec<(RecordType, String, bool)> {
        self.data
            .borrow()
            .records
            .iter()
            .filter(|record| record.name == name)
            .map(|record| (record.kind.clone(), record.content.clone(), record.proxied))
            .collect()
    }

    /// 桶上绑着的域名。
    #[must_use]
    pub fn bucket_names(&self, bucket: &str) -> Vec<String> {
        self.data
            .borrow()
            .buckets
            .get(bucket)
            .map(|domains| domains.iter().map(|domain| domain.domain.clone()).collect())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn custom_hostname_names(&self) -> Vec<String> {
        self.data
            .borrow()
            .hostnames
            .iter()
            .map(|found| found.hostname.clone())
            .collect()
    }

    #[must_use]
    pub fn connectors(&self) -> Vec<ConnectorRule> {
        self.data.borrow().connectors.clone()
    }

    fn missing(what: &str) -> CloudflareError {
        CloudflareError::new(&format!("{what} 不存在"), Some(404))
    }
}

impl CloudflareApi for InMemoryCloudflare {
    fn zones(&self) -> Result<Vec<Zone>, CloudflareError> {
        Ok(self.data.borrow().zones.clone())
    }

    fn request_activation_check(&self, _zone: &Zone) -> Result<(), CloudflareError> {
        Ok(())
    }

    fn ssl_mode(&self, zone: &Zone) -> Result<String, CloudflareError> {
        Ok(self
            .data
            .borrow()
            .ssl_modes
            .get(&zone.id)
            .cloned()
            .unwrap_or_else(|| "flexible".to_owned()))
    }

    fn set_ssl_mode(&self, zone: &Zone, mode: &str) -> Result<(), CloudflareError> {
        self.data
            .borrow_mut()
            .ssl_modes
            .insert(zone.id.clone(), mode.to_owned());
        Ok(())
    }

    fn records(&self, _zone: &Zone, name: &str) -> Result<Vec<DnsRecord>, CloudflareError> {
        Ok(self
            .data
            .borrow()
            .records
            .iter()
            .filter(|record| record.name == name)
            .cloned()
            .collect())
    }

    fn cnames_to(&self, _zone: &Zone, target: &str) -> Result<Vec<DnsRecord>, CloudflareError> {
        Ok(self
            .data
            .borrow()
            .records
            .iter()
            .filter(|record| record.kind == RecordType::Cname && record.content == target)
            .cloned()
            .collect())
    }

    fn swap_records(
        &self,
        _zone: &Zone,
        delete: &[DnsRecord],
        add: &[DnsRecord],
    ) -> Result<(), CloudflareError> {
        let mut data = self.data.borrow_mut();
        let doomed: Vec<&Option<String>> = delete.iter().map(|record| &record.id).collect();
        data.records.retain(|record| !doomed.contains(&&record.id));
        for record in add {
            data.insert_record(record);
        }
        Ok(())
    }

    fn fallback_origin(&self, _zone: &Zone) -> Result<Option<FallbackOrigin>, CloudflareError> {
        Ok(self.data.borrow().fallback.clone())
    }

    fn set_fallback_origin(&self, _zone: &Zone, origin: &str) -> Result<(), CloudflareError> {
        self.data.borrow_mut().fallback = Some(FallbackOrigin {
            origin: origin.to_owned(),
            status: "active".to_owned(),
        });
        Ok(())
    }

    fn delete_fallback_origin(&self, _zone: &Zone) -> Result<(), CloudflareError> {
        self.data.borrow_mut().fallback = None;
        Ok(())
    }

    fn custom_hostnames(&self, _zone: &Zone) -> Result<Vec<CustomHostname>, CloudflareError> {
        Ok(self.data.borrow().hostnames.clone())
    }

    fn custom_hostname(
        &self,
        _zone: &Zone,
        host: &str,
    ) -> Result<Option<CustomHostname>, CloudflareError> {
        Ok(self
            .data
            .borrow()
            .hostnames
            .iter()
            .find(|found| found.hostname == host)
            .cloned())
    }

    fn add_custom_hostname(
        &self,
        _zone: &Zone,
        host: &str,
        origin: &str,
    ) -> Result<CustomHostname, CloudflareError> {
        let mut data = self.data.borrow_mut();
        let hostname = CustomHostname {
            id: data.new_id(),
            hostname: host.to_owned(),
            origin: Some(origin.to_owned()),
            status: "active".to_owned(),
            ssl_status: "active".to_owned(),
            ownership: None,
        };
        data.hostnames.push(hostname.clone());
        Ok(hostname)
    }

    fn set_custom_hostname_origin(
        &self,
        _zone: &Zone,
        hostname_id: &str,
        origin: &str,
    ) -> Result<(), CloudflareError> {
        let mut data = self.data.borrow_mut();
        let found = data
            .hostnames
            .iter_mut()
            .find(|found| found.id == hostname_id)
            .ok_or_else(|| Self::missing("自定义主机名"))?;
        found.origin = Some(origin.to_owned());
        Ok(())
    }

    fn delete_custom_hostname(
        &self,
        _zone: &Zone,
        hostname_id: &str,
    ) -> Result<(), CloudflareError> {
        self.data
            .borrow_mut()
            .hostnames
            .retain(|found| found.id != hostname_id);
        Ok(())
    }

    fn dcv_delegation_uuid(&self, _zone: &Zone) -> Result<String, CloudflareError> {
        Ok("0123456789abcdef".to_owned())
    }

    fn create_origin_certificate(
        &self,
        _zone: &Zone,
        hostnames: &[String],
    ) -> Result<OriginCertificate, CloudflareError> {
        self.data
            .borrow_mut()
            .certificates
            .push(hostnames.join(","));
        Ok(OriginCertificate {
            id: hostnames.join(","),
            certificate: format!("CERT {}", hostnames.join(",")),
            private_key: "KEY".to_owned(),
        })
    }

    fn revoke_origin_certificate(&self, id: &str) -> Result<(), CloudflareError> {
        self.data
            .borrow_mut()
            .certificates
            .retain(|found| found != id);
        Ok(())
    }

    fn firewall_rules(&self, _zone: &Zone) -> Result<Option<Ruleset>, CloudflareError> {
        Ok(self.data.borrow().ruleset.clone())
    }

    fn add_firewall_rule(
        &self,
        _zone: &Zone,
        ruleset_id: &str,
        rule: &WafRule,
    ) -> Result<(), CloudflareError> {
        let mut data = self.data.borrow_mut();
        let id = data.new_id();
        let ruleset = data
            .ruleset
            .as_mut()
            .filter(|ruleset| ruleset.id == ruleset_id)
            .ok_or_else(|| Self::missing("规则集"))?;
        ruleset.rules.push(WafRule {
            id: Some(id),
            ..rule.clone()
        });
        Ok(())
    }

    fn delete_firewall_rule(
        &self,
        _zone: &Zone,
        _ruleset_id: &str,
        rule_id: &str,
    ) -> Result<(), CloudflareError> {
        if let Some(ruleset) = self.data.borrow_mut().ruleset.as_mut() {
            ruleset
                .rules
                .retain(|rule| rule.id.as_deref() != Some(rule_id));
        }
        Ok(())
    }

    fn connector_rules(&self, _zone: &Zone) -> Result<Vec<ConnectorRule>, CloudflareError> {
        Ok(self.data.borrow().connectors.clone())
    }

    fn set_connector_rules(
        &self,
        _zone: &Zone,
        rules: &[ConnectorRule],
    ) -> Result<(), CloudflareError> {
        self.data.borrow_mut().connectors = rules.to_vec();
        Ok(())
    }

    fn buckets(&self, _account_id: &str) -> Result<Vec<String>, CloudflareError> {
        Ok(self.data.borrow().buckets.keys().cloned().collect())
    }

    fn bucket_domains(
        &self,
        _account_id: &str,
        bucket: &str,
    ) -> Result<Vec<BucketDomain>, CloudflareError> {
        Ok(self
            .data
            .borrow()
            .buckets
            .get(bucket)
            .cloned()
            .unwrap_or_default())
    }

    fn sample_object(
        &self,
        _account_id: &str,
        bucket: &str,
    ) -> Result<Option<String>, CloudflareError> {
        let data = self.data.borrow();
        Ok(data
            .objects
            .keys()
            .find(|(found, _)| found == bucket)
            .map(|(_, key)| key.clone()))
    }

    fn put_object(
        &self,
        _account_id: &str,
        bucket: &str,
        key: &str,
        body: &str,
    ) -> Result<(), CloudflareError> {
        self.data
            .borrow_mut()
            .objects
            .insert((bucket.to_owned(), key.to_owned()), body.to_owned());
        Ok(())
    }

    fn delete_object(
        &self,
        _account_id: &str,
        bucket: &str,
        key: &str,
    ) -> Result<(), CloudflareError> {
        self.data
            .borrow_mut()
            .objects
            .remove(&(bucket.to_owned(), key.to_owned()));
        Ok(())
    }

    fn bind_bucket(&self, _zone: &Zone, bucket: &str, domain: &str) -> Result<(), CloudflareError> {
        let mut data = self.data.borrow_mut();
        let record = DnsRecord {
            comment: None,
            ..DnsRecord::proxied(RecordType::Cname, domain, R2_TARGET)
        };
        data.insert_record(&record);
        data.buckets
            .entry(bucket.to_owned())
            .or_default()
            .push(BucketDomain {
                domain: domain.to_owned(),
                statuses: vec!["active".to_owned(), "active".to_owned()],
            });
        Ok(())
    }

    fn unbind_bucket(
        &self,
        _account_id: &str,
        bucket: &str,
        domain: &str,
    ) -> Result<(), CloudflareError> {
        let mut data = self.data.borrow_mut();
        if let Some(domains) = data.buckets.get_mut(bucket) {
            domains.retain(|found| found.domain != domain);
        }
        data.records.retain(|record| record.name != domain);
        Ok(())
    }
}
