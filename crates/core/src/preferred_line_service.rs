use std::collections::BTreeSet;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::time::{Duration, Instant};

use crate::carrier_address::CarrierAddress;
use crate::cloudflare_api::CloudflareApi;
use crate::connector_rule::ConnectorRule;
use crate::dns_record::DnsRecord;
use crate::failure::Failure;
use crate::host_name::HostName;
use crate::host_report::{CarrierResult, HostReport, Line};
use crate::host_state::{HostKind, HostState};
use crate::media_url::MediaUrl;
use crate::network::Network;
use crate::panel::{PanelProvider, PanelSite, add_origin, ensure_domains, find_site};
use crate::panel_choice::PanelChoice;
use crate::probe::Probe;
use crate::record_type::RecordType;
use crate::site_choice::SiteChoice;
use crate::state_store::StateStore;
use crate::ui::Ui;
use crate::zone::Zone;

/// 「自定义主机名」要在后台手动启用一次,没有接口。
const CUSTOM_HOSTNAMES_PAGE: &str =
    "https://dash.cloudflare.com/?to=/:account/:zone/ssl-tls/custom-hostnames";

/// 用例要用到的端口。
#[derive(Clone, Copy)]
pub struct ServicePorts<'a> {
    pub cloudflare: &'a dyn CloudflareApi,
    pub network: &'a dyn Network,
    pub states: &'a dyn StateStore,
    pub ui: &'a dyn Ui,
}

/// 要添加的一个域名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddRequest {
    Web(HostName),
    Media(MediaUrl),
}

impl AddRequest {
    #[must_use]
    pub fn host(&self) -> &str {
        match self {
            Self::Web(host) => host.as_str(),
            Self::Media(url) => url.host.as_str(),
        }
    }
}

/// 批量操作里一个域名的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOutcome {
    pub host: String,
    pub result: Result<(), Failure>,
}

/// 本机记过的,或 Cloudflare 上已经指向优选域名的域名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHost {
    pub host: String,
    pub state: Option<HostState>,
}

/// 解析改在哪:Cloudflare 上的直接改;不在的告诉用户怎么改,改完再核对。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DnsMode {
    Cloudflare,
    Manual,
}

/// 一个域名归哪个区域管、解析怎么改。域名不在账号里时,`zone` 是借来承接自定义主机名的区域。
#[derive(Clone, Debug)]
struct Placement {
    zone: Zone,
    dns: DnsMode,
}

/// 两条线路的结果怎么比:网页比状态码,视频还要比内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comparison {
    Status,
    Content,
}

/// 准备的后半段(等证书、演练):多个域名先把前半段都做完,再一起等。
enum Pending {
    Web {
        placement: Placement,
        host: String,
        base: Probe,
    },
    Media {
        placement: Placement,
        host: String,
        origin: String,
        path: String,
        reference: Probe,
        needs_hostname: bool,
    },
}

/// 域名不在账号里时,要不要问用户借用哪个区域。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MissingZone {
    Ask,
    UseSaved,
}

/// 单域名优选:准备、切换、退回、清除、检查。每一步都先看现状,做好的就跳过,可以反复运行。
pub struct PreferredLineService<'a> {
    ports: ServicePorts<'a>,
    preferred: String,
    addresses: Vec<CarrierAddress>,
    zones: Vec<Zone>,
}

impl<'a> PreferredLineService<'a> {
    /// `preferred` 是优选域名,`addresses` 是它在各运营商的地址,`zones` 是账号里的区域。
    #[must_use]
    pub fn new(
        ports: ServicePorts<'a>,
        preferred: &str,
        addresses: Vec<CarrierAddress>,
        zones: Vec<Zone>,
    ) -> Self {
        Self {
            ports,
            preferred: preferred.to_owned(),
            addresses,
            zones,
        }
    }

    #[must_use]
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// 管着 `host` 的区域;有多个时取最长的。
    #[must_use]
    pub fn zone_of(&self, host: &str) -> Option<&Zone> {
        self.zones
            .iter()
            .filter(|zone| zone.contains(host))
            .max_by_key(|zone| zone.name.len())
    }

    // ------------------------------------------------------------ 批量

    /// 添加:只读地认出默认配置(源站、回源域名、桶),存成「未准备」。已有配置的不动。
    #[must_use]
    pub fn add_all(&self, requests: &[AddRequest]) -> Vec<HostOutcome> {
        let mut outcomes = Vec::new();
        for request in requests {
            let host = request.host().to_owned();
            self.ports.ui.section(&host);
            let result = self.plan(request).map(|state| {
                let detail = match state.kind {
                    HostKind::Web => format!(
                        "源站 {}，回源域名 {}",
                        if state.source.is_empty() {
                            "未识别".to_owned()
                        } else {
                            state.source.join("、")
                        },
                        state.origin
                    ),
                    HostKind::Media => format!(
                        "桶 {}，回源域名 {}",
                        state.bucket.as_deref().unwrap_or("未识别"),
                        state.origin
                    ),
                };
                self.ports.ui.ok(&detail);
            });
            if let Err(failure) = &result {
                self.ports.ui.fail(&failure.to_string());
            }
            outcomes.push(HostOutcome { host, result });
        }
        outcomes
    }

    fn plan(&self, request: &AddRequest) -> Result<HostState, Failure> {
        let host = request.host();
        if let Some(zone) = self.zone_of(host)
            && zone.status != "active"
        {
            // 还没生效的区域:顺手让 Cloudflare 再查一次 NS,准备时还没生效会在访问那一步失败
            let checked = self.ports.cloudflare.request_activation_check(zone).is_ok();
            self.ports.ui.warn(&format!(
                "{} 在 Cloudflare 上还没生效（{}），要在注册商那里把 NS 改成 Cloudflare 给的两个{}",
                zone.name,
                zone.status,
                if checked {
                    "；已请 Cloudflare 重新检查"
                } else {
                    ""
                }
            ));
        }
        if let Some(state) = self.load_state(host)? {
            self.ports.ui.ok("已有配置，保持不变");
            return Ok(state);
        }
        let state = match request {
            AddRequest::Web(_) => {
                let placement = self.placement(host, MissingZone::Ask)?;
                let zone = &placement.zone;
                if host == zone.name {
                    return Err(Failure::stopped(
                        "根域名不能这样做（Cloudflare 的限制），请用 www 这样的子域名",
                    ));
                }
                let source = self.guess_source(host, &placement)?;
                let origin = self.suggest_origin(zone, host, &source)?;
                let mut state = HostState::started(HostKind::Web, &zone.name, &origin);
                state.source = source;
                state
            }
            AddRequest::Media(url) => {
                let zone = self.zone_of(host).cloned().ok_or_else(|| {
                    Failure::stopped("R2 绑定的域名必须在同一个 Cloudflare 账号里")
                })?;
                if host == zone.name {
                    return Err(Failure::stopped("根域名不能这样做，请用子域名"));
                }
                let mut state =
                    HostState::started(HostKind::Media, &zone.name, &media_origin(&zone, host));
                state.bucket = match self.bound_bucket(host, &zone)? {
                    Some(bucket) => Some(bucket),
                    // 账号里只有一个桶时默认用它;有好几个就在配置里选,不选准备时再问
                    None => match self.ports.cloudflare.buckets(&zone.account_id)?.as_slice() {
                        [only] => Some(only.clone()),
                        _ => None,
                    },
                };
                state.path = match (&url.path, &state.bucket) {
                    (Some(path), _) => Some(path.clone()),
                    (None, Some(bucket)) => self
                        .ports
                        .cloudflare
                        .sample_object(&zone.account_id, bucket)?
                        .map(|key| format!("/{key}")),
                    (None, None) => None,
                };
                state
            }
        };
        self.ports.states.save(host, &state)?;
        Ok(state)
    }

    /// 默认的回源域名:现成的 origin 指向同一台就共用,否则用 origin-标签。
    fn suggest_origin(
        &self,
        zone: &Zone,
        host: &str,
        source: &[String],
    ) -> Result<String, Failure> {
        let want = address_set(source);
        let label = zone.label_of(host).replace('.', "-");
        for name in [
            format!("origin.{}", zone.name),
            format!("origin-{label}.{}", zone.name),
        ] {
            let current = self.ports.cloudflare.records(zone, &name)?;
            if current.is_empty()
                || (!want.is_empty()
                    && record_set(&current) == want
                    && current.iter().all(|record| record.proxied))
            {
                return Ok(name);
            }
        }
        Ok(format!("origin-{label}.{}", zone.name))
    }

    /// 逐个准备(按每个域名保存的配置);一个失败不影响其他。先把所有域名的前半段做完,再一起等证书。
    pub fn prepare_all(&self, hosts: &[String], panels: &dyn PanelProvider) -> Vec<HostOutcome> {
        let mut outcomes = Vec::new();
        let mut later = Vec::new();
        let mut cancelled = false;
        for host in hosts {
            let host = host.clone();
            if cancelled {
                outcomes.push(HostOutcome {
                    host,
                    result: Err(Failure::Cancelled),
                });
                continue;
            }
            self.ports.ui.section(&host);
            match self.start(&host, panels) {
                Ok(Some(pending)) => later.push((outcomes.len(), pending)),
                Ok(None) => {}
                Err(failure) => {
                    cancelled = failure == Failure::Cancelled;
                    self.ports.ui.fail(&failure.to_string());
                    outcomes.push(HostOutcome {
                        host,
                        result: Err(failure),
                    });
                    continue;
                }
            }
            outcomes.push(HostOutcome {
                host,
                result: Ok(()),
            });
        }
        for (index, pending) in later {
            let outcome = &mut outcomes[index];
            if cancelled {
                outcome.result = Err(Failure::Cancelled);
                continue;
            }
            self.ports.ui.section(&outcome.host);
            if let Err(failure) = self.finish(pending) {
                cancelled = failure == Failure::Cancelled;
                self.ports.ui.fail(&failure.to_string());
                outcome.result = Err(failure);
            }
        }
        outcomes
    }

    #[must_use]
    pub fn switch_all(&self, hosts: &[String], panels: &dyn PanelProvider) -> Vec<HostOutcome> {
        // 还没准备好的先一起准备(证书一起等),准备没通过的就不切
        let unready: Vec<String> = hosts
            .iter()
            .filter(|host| {
                self.load_state(host)
                    .ok()
                    .flatten()
                    .is_some_and(|state| !state.ready)
            })
            .cloned()
            .collect();
        let mut failed: Vec<HostOutcome> = Vec::new();
        if !unready.is_empty() {
            failed = self
                .prepare_all(&unready, panels)
                .into_iter()
                .filter(|outcome| outcome.result.is_err())
                .collect();
        }
        let rest: Vec<String> = hosts
            .iter()
            .filter(|host| !failed.iter().any(|outcome| &outcome.host == *host))
            .cloned()
            .collect();
        let mut outcomes = self.each(&rest, |host| self.switch(host));
        outcomes.extend(failed);
        outcomes
    }

    #[must_use]
    pub fn rollback_all(&self, hosts: &[String]) -> Vec<HostOutcome> {
        self.each(hosts, |host| self.rollback(host))
    }

    #[must_use]
    pub fn clean_all(&self, hosts: &[String], panels: &dyn PanelProvider) -> Vec<HostOutcome> {
        self.each(hosts, |host| self.clean(host, panels))
    }

    fn each(
        &self,
        hosts: &[String],
        mut action: impl FnMut(&str) -> Result<(), Failure>,
    ) -> Vec<HostOutcome> {
        let mut outcomes = Vec::new();
        let mut cancelled = false;
        for host in hosts {
            let result = if cancelled {
                Err(Failure::Cancelled)
            } else {
                self.ports.ui.section(host);
                let result = action(host);
                if let Err(failure) = &result {
                    cancelled = *failure == Failure::Cancelled;
                    self.ports.ui.fail(&failure.to_string());
                }
                result
            };
            outcomes.push(HostOutcome {
                host: host.clone(),
                result,
            });
        }
        outcomes
    }

    fn start(&self, host: &str, panels: &dyn PanelProvider) -> Result<Option<Pending>, Failure> {
        let mut state = self
            .load_state(host)?
            .ok_or_else(|| Failure::stopped("没有配置，请先「添加域名」"))?;
        match state.kind {
            HostKind::Web => {
                let placement = self.placement(host, MissingZone::UseSaved)?;
                if state.source.is_empty() {
                    state.source = self.guess_source(host, &placement)?;
                }
                if state.source.is_empty() {
                    state.source = vec![self.ask_source(host)?];
                }
                self.ports.states.save(host, &state)?;
                self.prepare_web(host, state, placement, panels)
            }
            HostKind::Media => {
                let zone = self.zone_of(host).cloned().ok_or_else(|| {
                    Failure::stopped("R2 绑定的域名必须在同一个 Cloudflare 账号里")
                })?;
                if state.bucket.is_none() {
                    state.bucket = Some(self.bucket_for(host, &zone)?);
                }
                if state.path.is_none() {
                    self.pick_probe_file(host, &zone, &mut state)?;
                }
                self.ports.states.save(host, &state)?;
                self.prepare_media(host, state, zone)
            }
        }
    }

    /// 没填演练文件:用桶里现有的一个;桶是空的就放一个小文本文件,清除时删掉。
    fn pick_probe_file(
        &self,
        host: &str,
        zone: &Zone,
        state: &mut HostState,
    ) -> Result<(), Failure> {
        let cloudflare = self.ports.cloudflare;
        let bucket = state.bucket.clone().unwrap_or_default();
        if let Some(key) = cloudflare.sample_object(&zone.account_id, &bucket)? {
            self.ports.ui.ok(&format!("演练文件用桶里的 {key}"));
            state.path = Some(format!("/{key}"));
            return Ok(());
        }
        let key = format!("youxuan-probe-{}.txt", random_label());
        let body = format!("优选工具演练文件 {host} {}", random_label());
        cloudflare.put_object(&zone.account_id, &bucket, &key, &body)?;
        self.ports
            .ui
            .ok(&format!("桶是空的，放了一个演练文件 {key}（清除时删掉）"));
        state.path = Some(format!("/{key}"));
        state.probe_object = Some(key);
        Ok(())
    }

    fn finish(&self, pending: Pending) -> Result<(), Failure> {
        match pending {
            Pending::Web {
                placement,
                host,
                base,
            } => self.finish_web(&placement, &host, &base),
            Pending::Media {
                placement,
                host,
                origin,
                path,
                reference,
                needs_hostname,
            } => {
                if needs_hostname {
                    self.wait_hostname(&placement, &host)?;
                }
                self.finish_media(&placement.zone, &host, &origin, &path, &reference)
            }
        }
    }

    fn ask_source(&self, host: &str) -> Result<String, Failure> {
        let title = format!("{host} 的服务器 IP（或源站域名）");
        loop {
            let answer = self
                .ports
                .ui
                .ask_text(&title)
                .ok_or_else(|| Failure::stopped("没有填服务器地址"))?;
            let answer = answer.trim();
            let is_ip = RecordType::for_address(answer) != RecordType::Cname;
            let host_name: Result<HostName, _> = answer.parse();
            if is_ip {
                return Ok(answer.to_owned());
            }
            if let Ok(host_name) = host_name {
                return Ok(host_name.as_str().to_owned());
            }
            self.ports.ui.warn(&format!("不像 IP 或域名：{answer}"));
        }
    }

    /// 已经绑着这个域名的桶;没有返回 `None`。
    fn bound_bucket(&self, host: &str, zone: &Zone) -> Result<Option<String>, Failure> {
        for bucket in self.ports.cloudflare.buckets(&zone.account_id)? {
            let domains = self
                .ports
                .cloudflare
                .bucket_domains(&zone.account_id, &bucket)?;
            if domains.iter().any(|domain| domain.domain == host) {
                return Ok(Some(bucket));
            }
        }
        Ok(None)
    }

    fn bucket_for(&self, host: &str, zone: &Zone) -> Result<String, Failure> {
        if let Some(bucket) = self.load_state(host)?.and_then(|state| state.bucket) {
            return Ok(bucket);
        }
        let buckets = self.ports.cloudflare.buckets(&zone.account_id)?;
        for bucket in &buckets {
            let domains = self
                .ports
                .cloudflare
                .bucket_domains(&zone.account_id, bucket)?;
            if domains.iter().any(|domain| domain.domain == host) {
                return Ok(bucket.clone());
            }
        }
        if buckets.is_empty() {
            return Err(Failure::stopped("这个账号里没有 R2 桶"));
        }
        let index = self
            .ports
            .ui
            .choose(&format!("{host} 的文件在哪个桶"), &buckets)
            .ok_or_else(|| Failure::stopped("没有选桶"))?;
        buckets
            .get(index)
            .cloned()
            .ok_or_else(|| Failure::stopped("没有选桶"))
    }

    // ------------------------------------------------------------ 公共小步骤

    fn load_state(&self, host: &str) -> Result<Option<HostState>, Failure> {
        Ok(self.ports.states.load(host)?)
    }

    fn update_state(&self, host: &str, change: impl FnOnce(&mut HostState)) -> Result<(), Failure> {
        if let Some(mut state) = self.load_state(host)? {
            change(&mut state);
            self.ports.states.save(host, &state)?;
        }
        Ok(())
    }

    /// 反复运行 `check`;网络抖动当作还没好。
    fn wait(
        &self,
        title: &str,
        timeout_seconds: u64,
        every_seconds: u64,
        mut check: impl FnMut() -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        let mut tolerant = || match check() {
            Err(failure) if failure.is_transient() => Ok(false),
            other => other,
        };
        self.ports.ui.wait(
            title,
            Duration::from_secs(timeout_seconds),
            Duration::from_secs(every_seconds),
            &mut tolerant,
        )
    }

    fn placement(&self, host: &str, missing: MissingZone) -> Result<Placement, Failure> {
        if let Some(zone) = self.zone_of(host) {
            return Ok(Placement {
                zone: zone.clone(),
                dns: DnsMode::Cloudflare,
            });
        }
        let saved = self.load_state(host)?.map(|state| state.zone);
        if let Some(zone) = self
            .zones
            .iter()
            .find(|zone| Some(&zone.name) == saved.as_ref())
        {
            return Ok(Placement {
                zone: zone.clone(),
                dns: DnsMode::Manual,
            });
        }
        if missing == MissingZone::UseSaved || self.zones.is_empty() {
            return Err(Failure::stopped("这个域名不在你的 Cloudflare 账号里"));
        }
        self.ports.ui.warn(&format!(
            "{host} 不在这个 Cloudflare 账号里，需要借用账号里的一个域名，解析要你自己改"
        ));
        let names: Vec<String> = self.zones.iter().map(|zone| zone.name.clone()).collect();
        let index = self
            .ports
            .ui
            .choose("借用哪个域名", &names)
            .ok_or_else(|| Failure::stopped("没有选借用的域名"))?;
        let zone = self
            .zones
            .get(index)
            .cloned()
            .ok_or_else(|| Failure::stopped("没有选借用的域名"))?;
        Ok(Placement {
            zone,
            dns: DnsMode::Manual,
        })
    }

    fn dns_get(&self, placement: &Placement, name: &str) -> Result<Vec<DnsRecord>, Failure> {
        if placement.dns == DnsMode::Cloudflare {
            return Ok(self.ports.cloudflare.records(&placement.zone, name)?);
        }
        let network = self.ports.network;
        let cname = network.lookup(name, &RecordType::Cname, None)?;
        let mut found: Vec<(RecordType, String)> = cname
            .into_iter()
            .take(1)
            .map(|content| (RecordType::Cname, content))
            .collect();
        if found.is_empty() {
            for kind in [RecordType::A, RecordType::Aaaa, RecordType::Txt] {
                let values = network.lookup(name, &kind, None)?;
                found.extend(values.into_iter().map(|value| (kind.clone(), value)));
            }
        }
        let records = found
            .into_iter()
            .map(|(kind, content)| DnsRecord {
                id: None,
                kind,
                name: name.to_owned(),
                content,
                proxied: false,
                ttl: 0,
                comment: None,
            })
            .collect();
        Ok(records)
    }

    fn dns_swap(
        &self,
        placement: &Placement,
        delete: &[DnsRecord],
        add: &[DnsRecord],
    ) -> Result<(), Failure> {
        if delete.is_empty() && add.is_empty() {
            return Ok(());
        }
        if placement.dns == DnsMode::Cloudflare {
            return Ok(self
                .ports
                .cloudflare
                .swap_records(&placement.zone, delete, add)?);
        }
        let mut lines: Vec<String> = delete
            .iter()
            .map(|record| format!("删除  {}  {}  {}", record.kind, record.name, record.content))
            .collect();
        lines.extend(
            add.iter().map(|record| {
                format!("添加  {}  {}  {}", record.kind, record.name, record.content)
            }),
        );
        self.ports.ui.warn(&format!(
            "这个域名的解析不在 Cloudflare，请到域名的 DNS 后台改：\n    {}",
            lines.join("\n    ")
        ));
        if !self.ports.ui.confirm("改好了吗？") {
            return Err(Failure::stopped("解析没有改"));
        }
        for record in add {
            let want = record.content.trim_matches('"');
            let title = format!("等 {} 的解析生效", record.name);
            let seen = self.wait(&title, 900, 10, || {
                let values = self
                    .ports
                    .network
                    .lookup(&record.name, &record.kind, None)?;
                Ok(values.iter().any(|value| value == want))
            })?;
            if !seen {
                return Err(Failure::Stopped(format!(
                    "等了 15 分钟还没查到 {} 的新解析，稍后重新运行即可接着做",
                    record.name
                )));
            }
        }
        Ok(())
    }

    fn on_preferred(&self, host: &str, records: &[DnsRecord]) -> Result<bool, Failure> {
        let saved_target = self.load_state(host)?.and_then(|state| state.target);
        let is_target =
            |content: &str| content == self.preferred || saved_target.as_deref() == Some(content);
        Ok(records.iter().any(|record| {
            record.kind == RecordType::Cname && !record.proxied && is_target(&record.content)
        }))
    }

    fn wildcard_of(&self, zone: &Zone) -> Result<Option<DnsRecord>, Failure> {
        let records = self
            .ports
            .cloudflare
            .records(zone, &format!("*.{}", zone.name))?;
        Ok(records
            .into_iter()
            .find(|record| record.kind.is_address() && record.proxied))
    }

    /// 从现有解析里猜源站地址:先看 `host` 自己的,再看 `*` 的。
    fn guess_source(&self, host: &str, placement: &Placement) -> Result<Vec<String>, Failure> {
        if placement.dns == DnsMode::Manual {
            let records = self.dns_get(placement, host)?;
            return Ok(records
                .into_iter()
                .filter(|record| record.kind.is_address())
                .map(|record| record.content)
                .collect());
        }
        let zone = &placement.zone;
        for name in [host.to_owned(), format!("*.{}", zone.name)] {
            let found: Vec<DnsRecord> = self
                .ports
                .cloudflare
                .records(zone, &name)?
                .into_iter()
                .filter(|record| record.kind.is_address())
                .collect();
            if !found.is_empty() && !self.on_preferred(host, &found)? {
                return Ok(found.into_iter().map(|record| record.content).collect());
            }
        }
        Ok(Vec::new())
    }

    /// 从三家运营商的优选地址各访问一次,返回不通的说明;空列表就是全通。
    fn rehearse(
        &self,
        host: &str,
        path: &str,
        base: &Probe,
        comparison: Comparison,
    ) -> Result<Vec<String>, Failure> {
        let mut bad = Vec::new();
        self.wait(
            &format!("从优选地址演练访问 {host}"),
            90,
            8,
            || {
                bad.clear();
                for carrier in &self.addresses {
                    let got = self.ports.network.probe(host, path, Some(&carrier.address));
                    let content_differs =
                        comparison == Comparison::Content && got.digest != base.digest;
                    if !got.matches(base) || content_differs {
                        bad.push(format!(
                            "{} {}:{}，应为 {}",
                            carrier.carrier,
                            carrier.address,
                            got.text(),
                            base.text()
                        ));
                    }
                }
                Ok(bad.is_empty())
            },
        )?;
        Ok(bad)
    }

    // ------------------------------------------------------------ 自定义主机名(网页必须,视频按需)

    fn ensure_hostname(
        &self,
        placement: &Placement,
        host: &str,
        origin: &str,
    ) -> Result<(), Failure> {
        let zone = &placement.zone;
        self.ensure_hostname_entry(zone, host, origin).map_err(|failure| match failure {
            Failure::Cloudflare(error) => Failure::Stopped(format!(
                "{error}。如果这个域名还没启用「自定义主机名」，先到后台点「启用」：{CUSTOM_HOSTNAMES_PAGE}"
            )),
            other => other,
        })?;

        // 证书验证交给 Cloudflare 自己做,以后自动续期也靠这条,不能删
        let uuid = self.ports.cloudflare.dcv_delegation_uuid(zone)?;
        let name = format!("_acme-challenge.{host}");
        let target = format!("{host}.{uuid}.dcv.cloudflare.com");
        let current = self.dns_get(placement, &name)?;
        let delegated = current
            .iter()
            .any(|record| record.kind == RecordType::Cname && record.content == target);
        if !delegated {
            let question = format!(
                "{name} 已有 {} 条记录，会和证书验证冲突。删掉它们？",
                current.len()
            );
            if !current.is_empty() && !self.ports.ui.confirm(&question) {
                return Err(Failure::Stopped(format!(
                    "{name} 的旧记录没有删，证书签不下来"
                )));
            }
            let delegation = DnsRecord::dns_only(RecordType::Cname, &name, &target);
            self.dns_swap(placement, &current, &[delegation])?;
        }
        self.ports.ui.ok("证书验证解析");
        Ok(())
    }

    fn ensure_hostname_entry(&self, zone: &Zone, host: &str, origin: &str) -> Result<(), Failure> {
        let cloudflare = self.ports.cloudflare;
        let fallback = cloudflare.fallback_origin(zone)?;
        if fallback.is_none() {
            cloudflare.set_fallback_origin(zone, origin)?;
        }
        let ready = self.wait("等回退源生效", 180, 4, || {
            Ok(cloudflare
                .fallback_origin(zone)?
                .is_some_and(|fallback| fallback.status == "active"))
        })?;
        if !ready {
            return Err(Failure::stopped(
                "回退源一直没有生效，请到 Cloudflare 的「自定义主机名」页面看一下",
            ));
        }
        let fallback_name = fallback.map_or_else(|| origin.to_owned(), |fallback| fallback.origin);
        self.ports.ui.ok(&format!("回退源 {fallback_name}"));
        match cloudflare.custom_hostname(zone, host)? {
            None => {
                cloudflare.add_custom_hostname(zone, host, origin)?;
            }
            Some(found) if found.origin.as_deref() != Some(origin) => {
                let question = format!(
                    "{host} 已有自定义主机名，源是 {}。改成 {origin}?",
                    found.origin.as_deref().unwrap_or("默认")
                );
                if !self.ports.ui.confirm(&question) {
                    return Err(Failure::stopped("自定义主机名的源不对，没有改"));
                }
                cloudflare.set_custom_hostname_origin(zone, &found.id, origin)?;
            }
            Some(_) => {}
        }
        self.ports.ui.ok(&format!("自定义主机名 {host}"));
        Ok(())
    }

    fn wait_hostname(&self, placement: &Placement, host: &str) -> Result<(), Failure> {
        let started = Instant::now();
        let mut asked = false;
        let title = format!("等 {host} 的证书签发（一般 5~10 分钟）");
        let issued = self.wait(&title, 1800, 10, || {
            let found = self
                .ports
                .cloudflare
                .custom_hostname(&placement.zone, host)?
                .ok_or_else(|| Failure::stopped("自定义主机名不见了"))?;
            // 多数情况会自动通过;一分钟还没过,再补一条所有权验证
            let overdue = started.elapsed() > Duration::from_secs(60);
            if let Some(owner) = &found.ownership
                && found.status != "active"
                && !asked
                && overdue
            {
                asked = true;
                if self.dns_get(placement, &owner.name)?.is_empty() {
                    let value = format!("\"{}\"", owner.value);
                    let check = DnsRecord::dns_only(RecordType::Txt, &owner.name, &value);
                    self.dns_swap(placement, &[], &[check])?;
                }
            }
            Ok(found.is_ready())
        })?;
        if !issued {
            return Err(Failure::stopped(
                "等了 30 分钟证书还没签下来，稍后重新运行「准备」会接着等",
            ));
        }
        self.ports.ui.ok("证书已签发");
        Ok(())
    }

    // ------------------------------------------------------------ 网页

    /// 确认回源域名可用:配置里给了就用它(没有解析就新建,指向同一台就共用,否则报错);没给就按默认规则选。
    fn pick_origin(
        &self,
        zone: &Zone,
        host: &str,
        source: &[String],
        preferred: &str,
    ) -> Result<String, Failure> {
        let name = if preferred.is_empty() {
            self.suggest_origin(zone, host, source)?
        } else {
            preferred.to_owned()
        };
        if !zone.contains(&name) || name == host {
            return Err(Failure::Stopped(format!(
                "回源域名 {name} 必须是 {} 下另一个子域名",
                zone.name
            )));
        }
        let want = address_set(source);
        let current = self.ports.cloudflare.records(zone, &name)?;
        if current.is_empty() {
            let records: Vec<DnsRecord> = want
                .iter()
                .map(|(kind, content)| DnsRecord::proxied(kind.clone(), &name, content))
                .collect();
            self.ports.cloudflare.swap_records(zone, &[], &records)?;
            return Ok(name);
        }
        if record_set(&current) == want && current.iter().all(|record| record.proxied) {
            return Ok(name);
        }
        Err(Failure::Stopped(format!(
            "回源域名 {name} 已有别的解析，请在配置里换一个"
        )))
    }

    fn ensure_full_ssl(&self, zone: &Zone) -> Result<(), Failure> {
        let mode = self.ports.cloudflare.ssl_mode(zone)?;
        if mode == "full" {
            return Ok(());
        }
        let question = format!(
            "{} 的 SSL 模式是 {mode}，要改成 full 才能用。会影响这个域名下的所有网站，改吗？",
            zone.name
        );
        if !self.ports.ui.confirm(&question) {
            return Err(Failure::stopped("SSL 模式不是 full"));
        }
        Ok(self.ports.cloudflare.set_ssl_mode(zone, "full")?)
    }

    fn probe_until_answer(&self, origin: &str) -> Result<Probe, Failure> {
        let mut result = Probe::failed("没有解析");
        self.wait(
            &format!("检查服务器认不认识 {origin}"),
            90,
            5,
            || {
                result = self.ports.network.probe(origin, "/", None);
                Ok(result.error.is_empty())
            },
        )?;
        Ok(result)
    }

    /// 让 Cloudflare 用 `origin` 这个名字连一次服务器;服务器不认识就去面板加上。
    fn check_origin(
        &self,
        host: &str,
        origin: &str,
        source: &[String],
        choice: &PanelChoice,
        panels: &dyn PanelProvider,
    ) -> Result<(), Failure> {
        let mut got = self.probe_until_answer(origin)?;
        if got.cloudflare_error == "525" {
            self.add_by_panel(host, origin, source, choice, panels)?;
            let accepted = self.wait("等服务器认识新域名", 60, 5, || {
                Ok(self.ports.network.probe(origin, "/", None).cloudflare_error != "525")
            })?;
            if !accepted {
                return Err(Failure::Stopped(format!(
                    "加了域名，服务器还是拒绝 {origin}：确认网站已开启 HTTPS，再重新运行"
                )));
            }
            got = self.probe_until_answer(origin)?;
        }
        if !got.error.is_empty() {
            return Err(Failure::Stopped(format!(
                "{origin} 访问不了：{}",
                got.error
            )));
        }
        if ["520", "521", "522", "523", "524"].contains(&got.cloudflare_error.as_str()) {
            return Err(Failure::Stopped(format!(
                "Cloudflare 连不上服务器({})：检查 IP、443 端口和防火墙",
                got.cloudflare_error
            )));
        }
        if !got.cloudflare_error.is_empty() {
            return Err(Failure::Stopped(format!(
                "{origin} 报错 {}",
                got.cloudflare_error
            )));
        }
        self.ports.ui.ok(&format!("服务器认识 {origin}"));
        Ok(())
    }

    /// 用面板把网站准备好:找到(或新建)网站,挂上访问域名和回源域名;新建的网站装上 Cloudflare 源服务器证书。
    /// 选了「手动」或连不上面板时什么都不做,后面服务器不认识回源域名时会请用户手动加。
    fn ensure_site(
        &self,
        zone: &Zone,
        host: &str,
        origin: &str,
        state: &HostState,
        panels: &dyn PanelProvider,
    ) -> Result<(), Failure> {
        if state.panel == PanelChoice::Manual {
            return Ok(());
        }
        let Some(panel) = panels.panel_for(&state.source, &state.panel)? else {
            return Ok(());
        };
        let ui = self.ports.ui;
        let (site, created) = match &state.site {
            SiteChoice::Named(name) => {
                let site = panel
                    .sites()?
                    .into_iter()
                    .find(|site| &site.name == name)
                    .ok_or_else(|| {
                        Failure::Stopped(format!("{}里没有网站「{name}」", panel.name()))
                    })?;
                (site, false)
            }
            SiteChoice::Auto => match find_site(panel.as_ref(), host)? {
                Some(site) => (site, false),
                None => (panel.create_site(host, state.proxy.as_deref())?, true),
            },
            SiteChoice::New => (panel.create_site(host, state.proxy.as_deref())?, true),
        };
        if created {
            self.update_state(host, |saved| saved.created_site = Some(site.clone()))?;
        }
        if created {
            let kind = state.proxy.as_ref().map_or_else(
                || "静态网站".to_owned(),
                |proxy| format!("反代网站 → {proxy}"),
            );
            ui.ok(&format!("{}：新建{kind}「{}」", panel.name(), site.name));
        }
        let added = ensure_domains(panel.as_ref(), &site, &[host, origin])?;
        if added.is_empty() {
            ui.ok(&format!(
                "{}：网站「{}」已挂着 {host} 和 {origin}",
                panel.name(),
                site.name
            ));
        } else {
            ui.ok(&format!(
                "{}：网站「{}」加上了 {}",
                panel.name(),
                site.name,
                added.join("、")
            ));
        }
        if created {
            let hostnames = [host.to_owned(), origin.to_owned()];
            let certificate = self
                .ports
                .cloudflare
                .create_origin_certificate(zone, &hostnames)?;
            let id = certificate.id.clone();
            self.update_state(host, |saved| saved.origin_certificate = Some(id))?;
            panel.enable_https(&site, &certificate)?;
            ui.ok("已装上 Cloudflare 源服务器证书，开启 HTTPS");
        }
        Ok(())
    }

    /// 接口能加就加,不行就请用户手动加。
    fn add_by_panel(
        &self,
        host: &str,
        origin: &str,
        source: &[String],
        choice: &PanelChoice,
        panels: &dyn PanelProvider,
    ) -> Result<(), Failure> {
        let ui = self.ports.ui;
        ui.warn(&format!(
            "服务器还不认识 {origin}，要给 {host} 的网站加上这个域名"
        ));
        if let Some(panel) = panels.panel_for(source, choice)? {
            match add_origin(panel.as_ref(), host, origin) {
                Ok(site) => {
                    ui.ok(&format!("{}：网站 {site} 加上了 {origin}", panel.name()));
                    return Ok(());
                }
                Err(error) => ui.warn(&format!("{error}。改成手动添加")),
            }
        }
        ui.warn(&format!(
            "请到服务器面板，给 {host} 的网站添加域名 {origin}，端口 80"
        ));
        if !ui.confirm("加好了吗？") {
            return Err(Failure::stopped("回源域名没有加到服务器上"));
        }
        Ok(())
    }

    fn prepare_web(
        &self,
        host: &str,
        mut state: HostState,
        placement: Placement,
        panels: &dyn PanelProvider,
    ) -> Result<Option<Pending>, Failure> {
        let source = state.source.clone();
        let zone = &placement.zone;
        let current = self.dns_get(&placement, host)?;
        if self.on_preferred(host, &current)? {
            self.ports.ui.ok("已经在用优选了");
            return Ok(None);
        }
        if host == zone.name {
            return Err(Failure::stopped(
                "根域名不能这样做（Cloudflare 的限制），请用 www 这样的子域名",
            ));
        }
        let others: BTreeSet<&str> = current
            .iter()
            .filter(|record| !record.kind.is_address())
            .map(|record| record.kind.as_str())
            .collect();
        if !others.is_empty() {
            let kinds: Vec<&str> = others.into_iter().collect();
            return Err(Failure::Stopped(format!(
                "{host} 上还有 {} 记录，没法改成优选用的 CNAME",
                kinds.join("、")
            )));
        }
        self.ensure_full_ssl(zone)?;
        let base = self.ports.network.probe(host, "/", None);
        let origin = self.pick_origin(zone, host, &source, &state.origin)?;
        self.ports
            .ui
            .ok(&format!("回源解析 {origin} → {}", source.join("、")));
        state.origin.clone_from(&origin);
        state.zone.clone_from(&zone.name);
        self.ports.states.save(host, &state)?;
        self.ensure_site(zone, host, &origin, &state, panels)?;
        self.check_origin(host, &origin, &source, &state.panel, panels)?;
        self.ensure_hostname(&placement, host, &origin)?;
        Ok(Some(Pending::Web {
            placement,
            host: host.to_owned(),
            base,
        }))
    }

    fn finish_web(&self, placement: &Placement, host: &str, base: &Probe) -> Result<(), Failure> {
        self.wait_hostname(placement, host)?;
        let bad = self.rehearse(host, "/", base, Comparison::Status)?;
        if !bad.is_empty() {
            return Err(Failure::Stopped(format!("演练没通过：{}", bad.join(";"))));
        }
        self.update_state(host, |state| state.ready = true)?;
        let message = if base.is_broken() {
            format!("演练通过，原来打不开({})，现在能连上服务器", base.text())
        } else {
            format!("演练通过，和现在的线路一致({})", base.text())
        };
        self.ports.ui.ok(&message);
        Ok(())
    }

    // ------------------------------------------------------------ 视频(R2)

    fn prepare_media(
        &self,
        host: &str,
        mut state: HostState,
        zone: Zone,
    ) -> Result<Option<Pending>, Failure> {
        let bucket = state.bucket.clone().unwrap_or_default();
        let path = state.path.clone().unwrap_or_default();
        let (bucket, path) = (bucket.as_str(), path.as_str());
        let cloudflare = self.ports.cloudflare;
        let ui = self.ports.ui;
        let placement = Placement {
            zone,
            dns: DnsMode::Cloudflare,
        };
        let zone = &placement.zone;
        if self.on_preferred(host, &self.dns_get(&placement, host)?)? {
            ui.ok("已经在用优选了");
            return Ok(None);
        }
        if host == zone.name {
            return Err(Failure::stopped("根域名不能这样做，请用子域名"));
        }
        if state.origin.is_empty() {
            state.origin = media_origin(zone, host);
        }
        let origin = state.origin.clone();
        if !zone.contains(&origin) || origin == host {
            return Err(Failure::Stopped(format!(
                "回源域名 {origin} 必须是 {} 下另一个子域名",
                zone.name
            )));
        }
        state.zone.clone_from(&zone.name);
        self.ports.states.save(host, &state)?;

        // 先复制访问限制,再绑域名,免得新域名有一段时间谁都能随便访问
        let ruleset = cloudflare.firewall_rules(zone)?;
        let rules = ruleset
            .as_ref()
            .map(|ruleset| ruleset.rules.as_slice())
            .unwrap_or_default();
        let have: BTreeSet<&str> = rules.iter().map(|rule| rule.expression.as_str()).collect();
        let copies: Vec<_> = rules
            .iter()
            .filter_map(|rule| rule.copy_for_origin(host, &origin))
            .filter(|copy| !have.contains(copy.expression.as_str()))
            .collect();
        if let Some(ruleset) = &ruleset {
            for copy in &copies {
                cloudflare.add_firewall_rule(zone, &ruleset.id, copy)?;
            }
        }
        let quoted_origin = format!("\"{origin}\"");
        if !copies.is_empty()
            || have
                .iter()
                .any(|expression| expression.contains(&quoted_origin))
        {
            ui.ok(&format!("访问限制已复制到 {origin}"));
        } else {
            ui.warn(&format!("{host} 没有访问限制规则，{origin} 也不会有"));
        }

        let bound = cloudflare.bucket_domains(&zone.account_id, bucket)?;
        let host_was_bound = bound.iter().any(|domain| domain.domain == host);
        if !bound.iter().any(|domain| domain.domain == origin) {
            if !cloudflare.records(zone, &origin)?.is_empty() {
                return Err(Failure::Stopped(format!("{origin} 已经有别的解析")));
            }
            cloudflare.bind_bucket(zone, bucket, &origin)?;
        }
        let mut reference = Probe::failed("没有解析");
        let served = self.wait(&format!("等 {origin} 能打开文件"), 600, 8, || {
            reference = self.ports.network.probe(&origin, path, None);
            Ok(reference.status == 200)
        })?;
        if !served {
            return Err(Failure::Stopped(format!(
                "{origin} 打不开这个文件：{}。检查桶名和文件网址",
                reference.text()
            )));
        }
        ui.ok(&format!("桶 {bucket} 已绑定 {origin}"));

        let simple =
            zone.is_direct_child(host) && self.try_simple(zone, &origin, path, &reference)?;
        if !simple {
            ui.warn("这个域名要多用一个自定义主机名");
            if host_was_bound {
                ui.warn(&format!(
                    "{host} 现在直接绑在 R2 上，签发证书期间继续走原来的线路"
                ));
            }
            self.ensure_hostname(&placement, host, &origin)?;
        }
        Ok(Some(Pending::Media {
            host: host.to_owned(),
            origin,
            path: path.to_owned(),
            reference,
            needs_hostname: !simple,
            placement,
        }))
    }

    fn finish_media(
        &self,
        zone: &Zone,
        host: &str,
        origin: &str,
        path: &str,
        reference: &Probe,
    ) -> Result<(), Failure> {
        let cloudflare = self.ports.cloudflare;
        let before = cloudflare.connector_rules(zone)?;
        let mine = before.iter().find(|rule| rule.mentions(host));
        if let Some(rule) = mine
            && rule.origin.as_deref() != Some(origin)
        {
            return Err(Failure::Stopped(format!(
                "{host} 已经有一条转到 {} 的 Cloud Connector 规则",
                rule.origin.as_deref().unwrap_or("别处")
            )));
        }
        let added = mine.is_none();
        if added {
            let mut rules = before.clone();
            rules.push(ConnectorRule::to_bucket(host, origin, None));
            cloudflare.set_connector_rules(zone, &rules)?;
        }
        let bad = self.rehearse(host, path, reference, Comparison::Content)?;
        if !bad.is_empty() {
            if added {
                cloudflare.set_connector_rules(zone, &before)?;
            }
            return Err(Failure::Stopped(format!(
                "演练没通过，规则已撤回：{}",
                bad.join(";")
            )));
        }
        self.update_state(host, |state| state.ready = true)?;
        self.ports.ui.ok("转发规则已生效，演练通过，内容一致");
        Ok(())
    }

    /// 用一个临时域名模拟切换后的样子(只有一条灰云记录),看不加自定义主机名行不行。
    fn try_simple(
        &self,
        zone: &Zone,
        origin: &str,
        path: &str,
        reference: &Probe,
    ) -> Result<bool, Failure> {
        let cloudflare = self.ports.cloudflare;
        let test = format!("yxtest-{}.{}", random_label(), zone.name);
        let record = DnsRecord::dns_only(RecordType::Cname, &test, &self.preferred);
        cloudflare.swap_records(zone, &[], &[record])?;
        let outcome = (|| {
            let mut rules = cloudflare.connector_rules(zone)?;
            rules.push(ConnectorRule::to_bucket(&test, origin, Some(path)));
            cloudflare.set_connector_rules(zone, &rules)?;
            let bad = self.rehearse(&test, path, reference, Comparison::Content)?;
            Ok::<bool, Failure>(bad.is_empty())
        })();
        // 先删临时域名的解析,再撤规则;撤规则失败也不留下临时解析
        let leftovers = cloudflare.records(zone, &test)?;
        cloudflare.swap_records(zone, &leftovers, &[])?;
        let rules = cloudflare.connector_rules(zone)?;
        if rules.iter().any(|rule| rule.mentions(&test)) {
            let rest: Vec<ConnectorRule> = rules
                .into_iter()
                .filter(|rule| !rule.mentions(&test))
                .collect();
            cloudflare.set_connector_rules(zone, &rest)?;
        }
        outcome
    }

    // ------------------------------------------------------------ 切换、退回、清除

    /// 正式改走优选。切换前后各演练一次。
    ///
    /// # Errors
    /// 没准备好、演练不通过、Cloudflare 报错。
    pub fn switch(&self, host: &str) -> Result<(), Failure> {
        let state = self
            .load_state(host)?
            .filter(|state| state.ready)
            .ok_or_else(|| Failure::stopped("还没准备好，先运行「准备」"))?;
        let placement = self.placement(host, MissingZone::UseSaved)?;
        let mut current = self.dns_get(&placement, host)?;
        if self.on_preferred(host, &current)? {
            self.ports.ui.ok("已经在用优选了");
            return Ok(());
        }
        let media = state.kind == HostKind::Media;
        let path = state.probe_path().to_owned();
        let comparison = if media {
            Comparison::Content
        } else {
            Comparison::Status
        };
        let base = if media {
            self.ports.network.probe(&state.origin, &path, None)
        } else {
            self.ports.network.probe(host, "/", None)
        };
        let bad = self.rehearse(host, &path, &base, comparison)?;
        if !bad.is_empty() {
            return Err(Failure::Stopped(format!(
                "切换前的检查没通过，没有切换：{}",
                bad.join(";")
            )));
        }

        let zone = &placement.zone;
        let bucket = state.bucket.clone().unwrap_or_default();
        let bound = media
            && self
                .ports
                .cloudflare
                .bucket_domains(&zone.account_id, &bucket)?
                .iter()
                .any(|domain| domain.domain == host);
        // 退回后再切换时,域名已经不绑在 R2 上了;「原本绑着」要一直记着,清除时才会绑回去
        let once_bound = bound || state.bound;
        let original: Vec<DnsRecord> = current.iter().map(DnsRecord::without_id).collect();
        let preferred = self.preferred.clone();
        self.update_state(host, |state| {
            state.target = Some(preferred);
            state.bound = once_bound;
            state.original = original;
        })?;
        if bound {
            self.ports
                .cloudflare
                .unbind_bucket(&zone.account_id, &bucket, host)?;
            let released = self.wait("等 R2 解绑", 120, 3, || {
                Ok(self.dns_get(&placement, host)?.is_empty())
            })?;
            if !released {
                return Err(Failure::Stopped(format!(
                    "R2 解绑后 {host} 的旧解析还在，请到 DNS 页面看一下"
                )));
            }
            current.clear();
        }
        let line = DnsRecord::dns_only(RecordType::Cname, host, &self.preferred);
        self.dns_swap(&placement, &current, &[line])?;
        let seen = self.wait("等新解析生效", 300, 5, || {
            let values = self.ports.network.lookup(host, &RecordType::Cname, None)?;
            Ok(values.contains(&self.preferred))
        })?;
        if !seen {
            self.ports.ui.warn("还没查到新解析，可能要再等几分钟");
        }
        let bad = self.rehearse(host, &path, &base, comparison)?;
        if !bad.is_empty() {
            return Err(Failure::Stopped(format!(
                "已经切换，但访问不正常，建议马上退回：{}",
                bad.join(";")
            )));
        }
        self.ports.ui.ok("已切换到优选");
        Ok(())
    }

    /// 只改 `host` 这一条解析,其余准备好的都留着,以后可以再切。
    ///
    /// # Errors
    /// 找不到回源域名、退回后普通线路不通、Cloudflare 报错。
    pub fn rollback(&self, host: &str) -> Result<(), Failure> {
        let state = self.load_state(host)?;
        let placement = self.placement(host, MissingZone::UseSaved)?;
        let zone = &placement.zone;
        let current = self.dns_get(&placement, host)?;
        if !self.on_preferred(host, &current)? {
            self.ports.ui.ok("现在没有走优选，不用退回");
            return Ok(());
        }
        let mut original = match &state {
            Some(state) if !state.bound => state.original.clone(),
            _ => Vec::new(),
        };
        let manual = placement.dns == DnsMode::Manual;
        if original.is_empty() && !manual && self.wildcard_of(zone)?.is_none() {
            let origin = self.origin_for(state.as_ref(), zone, host)?;
            original = vec![DnsRecord::proxied(RecordType::Cname, host, &origin)];
        }
        if original.is_empty() && manual {
            let origin = self.origin_for(state.as_ref(), zone, host)?;
            original = vec![DnsRecord::dns_only(RecordType::Cname, host, &origin)];
        }
        let addresses: Vec<DnsRecord> = current
            .into_iter()
            .filter(|record| record.kind.is_address())
            .collect();
        self.dns_swap(&placement, &addresses, &original)?;

        let path = state.as_ref().map_or("/", HostState::probe_path).to_owned();
        let origin = self.origin_for(state.as_ref(), zone, host)?;
        let address = self
            .ports
            .network
            .lookup(&origin, &RecordType::A, None)?
            .into_iter()
            .next()
            .ok_or_else(|| Failure::Stopped(format!("{origin} 解析不到地址")))?;
        let mut result = Probe::default();
        let normal = self.wait("检查普通线路", 120, 5, || {
            result = self.ports.network.probe(host, &path, Some(&address));
            Ok(!result.is_broken())
        })?;
        if !normal {
            return Err(Failure::Stopped(format!(
                "已退回，但普通线路访问不正常：{}",
                result.text()
            )));
        }
        self.ports
            .ui
            .ok(&format!("已退回普通线路({})", result.text()));
        Ok(())
    }

    fn origin_for(
        &self,
        state: Option<&HostState>,
        zone: &Zone,
        host: &str,
    ) -> Result<String, Failure> {
        if let Some(state) = state {
            return Ok(state.origin.clone());
        }
        self.origin_of(zone, host)
    }

    /// 没有本机记录时(比如以前手动配的),从 Cloudflare 上找回源域名。
    fn origin_of(&self, zone: &Zone, host: &str) -> Result<String, Failure> {
        let rules = self.ports.cloudflare.connector_rules(zone)?;
        if let Some(origin) = rules
            .into_iter()
            .find(|rule| rule.mentions(host))
            .and_then(|rule| rule.origin)
        {
            return Ok(origin);
        }
        if let Some(origin) = self
            .ports
            .cloudflare
            .custom_hostname(zone, host)?
            .and_then(|found| found.origin)
        {
            return Ok(origin);
        }
        Err(Failure::Stopped(format!(
            "找不到 {host} 的回源域名，没法自动退回"
        )))
    }

    /// 删掉为 `host` 准备的东西,回到没做过优选的样子。正在走优选时不许删。
    ///
    /// # Errors
    /// 没有本机记录、还在走优选、R2 绑不回去、Cloudflare 报错。
    pub fn clean(&self, host: &str, panels: &dyn PanelProvider) -> Result<(), Failure> {
        let state = self
            .load_state(host)?
            .ok_or_else(|| Failure::stopped("本机没有这个域名的准备记录，不敢乱删，请手动清理"))?;
        let cloudflare = self.ports.cloudflare;
        let placement = self.placement(host, MissingZone::UseSaved)?;
        let zone = &placement.zone;
        let origin = state.origin.as_str();
        if self.on_preferred(host, &self.dns_get(&placement, host)?)? {
            self.rollback(host)?;
        }

        // 配置里的回源域名可能改过还没重新准备:Cloudflare 上实际用的那个也要清
        let mut applied = None;
        if let Some(found) = cloudflare.custom_hostname(zone, host)? {
            applied = found.origin.clone().filter(|used| used != origin);
            cloudflare.delete_custom_hostname(zone, &found.id)?;
            for name in [
                format!("_acme-challenge.{host}"),
                format!("_cf-custom-hostname.{host}"),
            ] {
                let ours: Vec<DnsRecord> = self
                    .dns_get(&placement, &name)?
                    .into_iter()
                    .filter(|record| placement.dns == DnsMode::Manual || record.is_marked())
                    .collect();
                self.dns_swap(&placement, &ours, &[])?;
            }
        }

        match state.kind {
            HostKind::Media => self.clean_media(&placement, host, &state)?,
            HostKind::Web => {
                if let Some(applied) = &applied {
                    self.clean_web(zone, applied)?;
                }
                self.clean_web(zone, origin)?;
            }
        }
        // 退回时工具补的「域名 → 回源域名」;回源域名删掉(或从 R2 解绑)后它就指向空了
        if self.ports.cloudflare.records(zone, origin)?.is_empty() {
            let dangling: Vec<DnsRecord> = self
                .dns_get(&placement, host)?
                .into_iter()
                .filter(|record| record.is_marked() && record.content == origin)
                .collect();
            self.dns_swap(&placement, &dangling, &[])?;
        }
        if let Some(site) = &state.created_site {
            self.delete_created_site(site, &state, panels);
        }
        if let Some(id) = &state.origin_certificate {
            match cloudflare.revoke_origin_certificate(id) {
                Ok(()) => self.ports.ui.ok("已吊销工具签的源服务器证书"),
                Err(error) => self
                    .ports
                    .ui
                    .warn(&format!("源服务器证书没吊销掉：{error}")),
            }
        }
        if let (Some(key), Some(bucket)) = (&state.probe_object, &state.bucket) {
            // 删不掉不挡住清除
            match cloudflare.delete_object(&zone.account_id, bucket, key) {
                Ok(()) => self.ports.ui.ok(&format!("已删除演练文件 {key}")),
                Err(error) => self
                    .ports
                    .ui
                    .warn(&format!("演练文件 {key} 没删掉：{error}")),
            }
        }
        self.ports.states.remove(host)?;
        let suffix = match state.kind {
            HostKind::Web if state.created_site.is_some() => "",
            HostKind::Web => "。面板里加的回源域名没有删，不想留就自己去面板删",
            HostKind::Media => "",
        };
        self.ports.ui.ok(&format!("已清除{suffix}"));
        Ok(())
    }

    /// 删掉工具新建的网站;删不掉只提示,不挡住清除。
    fn delete_created_site(&self, site: &PanelSite, state: &HostState, panels: &dyn PanelProvider) {
        let ui = self.ports.ui;
        let left = format!("面板里的网站「{}」没删，不想留就自己去面板删", site.name);
        match panels.panel_for(&state.source, &state.panel) {
            Ok(Some(panel)) => match panel.delete_site(site) {
                Ok(()) => ui.ok(&format!(
                    "{}：已删除工具新建的网站「{}」",
                    panel.name(),
                    site.name
                )),
                Err(error) => ui.warn(&format!("{error}。{left}")),
            },
            Ok(None) => ui.warn(&left),
            Err(error) => ui.warn(&format!("{error}。{left}")),
        }
    }

    fn clean_media(
        &self,
        placement: &Placement,
        host: &str,
        state: &HostState,
    ) -> Result<(), Failure> {
        let cloudflare = self.ports.cloudflare;
        let ui = self.ports.ui;
        let zone = &placement.zone;
        let account = zone.account_id.as_str();
        let origin = state.origin.as_str();
        let bucket = state
            .bucket
            .as_deref()
            .ok_or_else(|| Failure::stopped("本机记录里没有桶名，不敢乱删，请手动清理"))?;
        let is_bound = |domain: &str| -> Result<bool, Failure> {
            Ok(cloudflare
                .bucket_domains(account, bucket)?
                .iter()
                .any(|found| found.domain == domain))
        };
        if state.bound && !is_bound(host)? {
            let addresses: Vec<DnsRecord> = self
                .dns_get(placement, host)?
                .into_iter()
                .filter(|record| record.kind.is_address())
                .collect();
            self.dns_swap(placement, &addresses, &[])?;
            cloudflare.bind_bucket(zone, bucket, host)?;
        }
        if state.bound {
            // 转发规则还在时,没绑好也能打开文件,所以要看 R2 自己的状态,不能只看能不能访问
            let again = self.wait(&format!("把 {host} 重新绑回 R2"), 900, 8, || {
                Ok(cloudflare
                    .bucket_domains(account, bucket)?
                    .iter()
                    .any(|found| found.domain == host && found.is_active()))
            })?;
            if !again {
                return Err(Failure::Stopped(format!(
                    "{host} 还没绑回 R2，其余的先不删；稍后再运行一次「清除」"
                )));
            }
            ui.ok(&format!("{host} 已绑回 R2"));
        }
        let rules = cloudflare.connector_rules(zone)?;
        let rest: Vec<ConnectorRule> = rules
            .iter()
            .filter(|rule| !rule.is_ours_for(host))
            .cloned()
            .collect();
        if rest.len() != rules.len() {
            cloudflare.set_connector_rules(zone, &rest)?;
        }
        if is_bound(origin)? {
            cloudflare.unbind_bucket(account, bucket, origin)?;
        }
        if let Some(ruleset) = cloudflare.firewall_rules(zone)? {
            for rule in &ruleset.rules {
                if let Some(id) = &rule.id
                    && rule.is_copy_for(origin)
                {
                    cloudflare.delete_firewall_rule(zone, &ruleset.id, id)?;
                }
            }
        }
        if state.bound {
            let path = state.probe_path();
            let opens = self.wait(&format!("检查 {host}"), 300, 8, || {
                Ok(self.ports.network.probe(host, path, None).status == 200)
            })?;
            if !opens {
                return Err(Failure::Stopped(format!(
                    "{host} 绑回 R2 后打不开，请到 R2 的「自定义域」看一下"
                )));
            }
        }
        Ok(())
    }

    fn clean_web(&self, zone: &Zone, origin: &str) -> Result<(), Failure> {
        let cloudflare = self.ports.cloudflare;
        let hostnames = cloudflare.custom_hostnames(zone)?;
        // origin 可能被别的域名共用;回退源也可能指着它
        if hostnames
            .iter()
            .any(|found| found.origin.as_deref() == Some(origin))
        {
            return Ok(());
        }
        let mut fallback = cloudflare.fallback_origin(zone)?;
        let fallback_is_origin = fallback
            .as_ref()
            .is_some_and(|fallback| fallback.origin == origin);
        if hostnames.is_empty() && fallback_is_origin {
            cloudflare.delete_fallback_origin(zone)?;
            self.wait("等回退源删除", 60, 3, || {
                Ok(cloudflare.fallback_origin(zone)?.is_none())
            })?;
            fallback = None;
        }
        if fallback.is_some_and(|fallback| fallback.origin == origin) {
            return Ok(());
        }
        let ours: Vec<DnsRecord> = cloudflare
            .records(zone, origin)?
            .into_iter()
            .filter(DnsRecord::is_marked)
            .collect();
        if ours.is_empty() {
            return Ok(());
        }
        // 回退源刚删掉时,它用过的解析要过几秒才删得掉
        let mut last_error = None;
        let removed = self.wait("删除回源解析", 60, 5, || {
            match cloudflare.swap_records(zone, &ours, &[]) {
                Ok(()) => Ok(true),
                Err(error) => {
                    last_error = Some(error);
                    Ok(false)
                }
            }
        })?;
        match (removed, last_error) {
            (false, Some(error)) => Err(error.into()),
            _ => Ok(()),
        }
    }

    // ------------------------------------------------------------ 只读

    /// 这个域名现在走哪条线路、准备到哪一步、三家运营商通不通。
    ///
    /// # Errors
    /// 读不了 Cloudflare 或本机记录。
    pub fn look(&self, host: &str) -> Result<HostReport, Failure> {
        let state = self.load_state(host)?;
        let zone = self.zone_of(host).cloned();
        let placement = match &zone {
            Some(zone) => Placement {
                zone: zone.clone(),
                dns: DnsMode::Cloudflare,
            },
            None => Placement {
                zone: Zone {
                    id: String::new(),
                    name: String::new(),
                    account_id: String::new(),
                    status: String::new(),
                },
                dns: DnsMode::Manual,
            },
        };
        let current = self.dns_get(&placement, host)?;
        let line = if self.on_preferred(host, &current)? {
            Line::Preferred
        } else {
            Line::Normal
        };
        // 令牌没有「SSL 和证书」权限时证书查不了,其余照样检查
        let certificate = match &zone {
            Some(zone) => match self.ports.cloudflare.custom_hostname(zone, host) {
                Ok(found) => found
                    .map(|found| match found.ssl_status.as_str() {
                        "active" => "有效".to_owned(),
                        "pending_validation" => "待验证".to_owned(),
                        other => other.to_owned(),
                    })
                    .unwrap_or_default(),
                Err(error) if error.is_rejected() => "查不了".to_owned(),
                Err(error) => return Err(error.into()),
            },
            None => String::new(),
        };
        let path = state.as_ref().map_or("/", HostState::probe_path);
        let now = self.ports.network.probe(host, path, None).text();
        let carriers = self
            .addresses
            .iter()
            .map(|carrier| CarrierResult {
                carrier: carrier.carrier.clone(),
                text: self
                    .ports
                    .network
                    .probe(host, path, Some(&carrier.address))
                    .text(),
            })
            .collect();
        Ok(HostReport {
            host: host.to_owned(),
            line,
            ready: state.is_some_and(|state| state.ready),
            certificate,
            now,
            carriers,
        })
    }

    /// 本机记过的,加上 Cloudflare 里已经指向优选域名的灰云 CNAME。
    /// 后者本机没有配置的(手动配的),按 Cloudflare 上现有的设置认出配置并记下。
    ///
    /// # Errors
    /// 读不了 Cloudflare 或本机记录。
    pub fn known_hosts(&self) -> Result<Vec<KnownHost>, Failure> {
        let mut found: Vec<KnownHost> = Vec::new();
        for host in self.ports.states.hosts()? {
            let state = self.load_state(&host)?;
            found.push(KnownHost { host, state });
        }
        for zone in &self.zones {
            for record in self.ports.cloudflare.cnames_to(zone, &self.preferred)? {
                if !record.proxied && !found.iter().any(|known| known.host == record.name) {
                    let state = self.recognize(zone, &record.name);
                    if let Some(state) = &state {
                        self.ports.states.save(&record.name, state)?;
                        self.ports.ui.ok(&format!(
                            "认出 {}（{}，回源域名 {}）",
                            record.name,
                            state.kind.label(),
                            state.origin
                        ));
                    }
                    found.push(KnownHost {
                        host: record.name,
                        state,
                    });
                }
            }
        }
        found.sort_by(|left, right| left.host.cmp(&right.host));
        Ok(found)
    }
}

impl PreferredLineService<'_> {
    /// 已经在走优选、但本机没有配置的域名:从 Cloudflare 上的设置认出来。
    /// 有自定义主机名的是网页,有 Cloud Connector 规则的是视频;都没有返回 `None`。读不到的当作没有。
    fn recognize(&self, zone: &Zone, host: &str) -> Option<HostState> {
        let cloudflare = self.ports.cloudflare;
        if let Ok(Some(found)) = cloudflare.custom_hostname(zone, host) {
            let origin = match found.origin.clone() {
                Some(origin) => origin,
                None => cloudflare.fallback_origin(zone).ok()??.origin,
            };
            let mut state = HostState::started(HostKind::Web, &zone.name, &origin);
            state.source = cloudflare
                .records(zone, &origin)
                .unwrap_or_default()
                .into_iter()
                .filter(|record| record.kind.is_address())
                .map(|record| record.content)
                .collect();
            state.ready = found.is_ready();
            state.target = Some(self.preferred.clone());
            return Some(state);
        }
        let rule = cloudflare
            .connector_rules(zone)
            .ok()?
            .into_iter()
            .find(|rule| rule.mentions(host) && rule.origin.is_some())?;
        let origin = rule.origin?;
        let bucket = cloudflare
            .buckets(&zone.account_id)
            .ok()?
            .into_iter()
            .find(|bucket| {
                cloudflare
                    .bucket_domains(&zone.account_id, bucket)
                    .is_ok_and(|domains| domains.iter().any(|domain| domain.domain == origin))
            });
        let mut state = HostState::started(HostKind::Media, &zone.name, &origin);
        if let Some(bucket) = &bucket {
            state.path = cloudflare
                .sample_object(&zone.account_id, bucket)
                .ok()
                .flatten()
                .map(|key| format!("/{key}"));
        }
        state.ready = bucket.is_some() && state.path.is_some();
        state.bucket = bucket;
        state.target = Some(self.preferred.clone());
        // 视频域名本来就是直接绑在 R2 上的:清除时绑回去
        state.bound = true;
        Some(state)
    }
}

/// 源站地址要的记录:(类型, 内容)。
fn address_set(source: &[String]) -> BTreeSet<(RecordType, String)> {
    source
        .iter()
        .map(|address| (RecordType::for_address(address), address.clone()))
        .collect()
}

fn record_set(records: &[DnsRecord]) -> BTreeSet<(RecordType, String)> {
    records
        .iter()
        .map(|record| (record.kind.clone(), record.content.clone()))
        .collect()
}

/// 视频默认的回源域名:标签-origin.区域。
fn media_origin(zone: &Zone, host: &str) -> String {
    format!(
        "{}-origin.{}",
        zone.label_of(host).replace('.', "-"),
        zone.name
    )
}

/// 临时演练域名用的 6 位十六进制。
fn random_label() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(Instant::now().elapsed().as_nanos());
    format!("{:06x}", hasher.finish() & 0x00ff_ffff)
}
