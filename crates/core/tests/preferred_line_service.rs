//! 和 Python 版 tests/test_flow.py 一一对应的用例测试,用内存实现跑。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use yx_core::{
    CarrierAddress, CloudflareApi as _, ConnectorRule, CustomHostname, DnsRecord, Failure,
    HostKind, HostState, InMemoryCloudflare, InMemoryStateStore, Network, NetworkError,
    OriginCertificate, Panel, PanelChoice, PanelError, PanelProvider, PanelSite,
    PreferredLineService, Probe, RecordType, ServicePorts, StateStore, Ui, Zone, add_origin,
};

const PREFERRED: &str = "best.example.net";

fn zone() -> Zone {
    Zone {
        id: "z".to_owned(),
        name: "example.com".to_owned(),
        account_id: "a".to_owned(),
        status: "active".to_owned(),
    }
}

fn good() -> Probe {
    Probe {
        status: 200,
        digest: "same".to_owned(),
        ..Probe::default()
    }
}

/// 解析:CNAME 都指向优选域名,其余都是同一个 IP。访问:默认都正常,可以换成别的规则。
/// 按 (域名, 连到的地址) 给出访问结果。
type ProbeRule = Box<dyn Fn(&str, Option<&str>) -> Probe>;

struct FakeNetwork {
    probe: ProbeRule,
}

impl Default for FakeNetwork {
    fn default() -> Self {
        Self {
            probe: Box::new(|_, _| good()),
        }
    }
}

impl Network for FakeNetwork {
    fn lookup(
        &self,
        _name: &str,
        kind: &RecordType,
        _subnet: Option<&str>,
    ) -> Result<Vec<String>, NetworkError> {
        Ok(vec![if *kind == RecordType::Cname {
            PREFERRED.to_owned()
        } else {
            "198.51.100.1".to_owned()
        }])
    }

    fn probe(&self, host: &str, _path: &str, address: Option<&str>) -> Probe {
        (self.probe)(host, address)
    }
}

/// 记下说过的话;确认一律回答 `answer`;等待只检查一次。
#[derive(Default)]
struct FakeUi {
    log: RefCell<Vec<String>>,
    refuse: bool,
}

impl Ui for FakeUi {
    fn section(&self, title: &str) {
        self.log.borrow_mut().push(title.to_owned());
    }
    fn ok(&self, text: &str) {
        self.log.borrow_mut().push(text.to_owned());
    }
    fn warn(&self, text: &str) {
        self.log.borrow_mut().push(text.to_owned());
    }
    fn fail(&self, text: &str) {
        self.log.borrow_mut().push(text.to_owned());
    }
    fn confirm(&self, question: &str) -> bool {
        self.log.borrow_mut().push(question.to_owned());
        !self.refuse
    }
    fn choose(&self, _title: &str, _options: &[String]) -> Option<usize> {
        Some(0)
    }
    fn ask_text(&self, _title: &str) -> Option<String> {
        None
    }
    fn wait(
        &self,
        _title: &str,
        _timeout: Duration,
        _every: Duration,
        check: &mut dyn FnMut() -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        check()
    }
}

struct World {
    cloudflare: InMemoryCloudflare,
    network: FakeNetwork,
    states: InMemoryStateStore,
    ui: FakeUi,
}

impl World {
    fn new(records: &[DnsRecord]) -> Self {
        let cloudflare = InMemoryCloudflare::with_zone(zone());
        for record in records {
            cloudflare.add_record(record);
        }
        Self {
            cloudflare,
            network: FakeNetwork::default(),
            states: InMemoryStateStore::default(),
            ui: FakeUi::default(),
        }
    }

    fn service(&self) -> PreferredLineService<'_> {
        let ports = ServicePorts {
            cloudflare: &self.cloudflare,
            network: &self.network,
            states: &self.states,
            ui: &self.ui,
        };
        let addresses = vec![CarrierAddress {
            carrier: "电信".to_owned(),
            address: "198.51.100.1".to_owned(),
        }];
        PreferredLineService::new(ports, PREFERRED, addresses, vec![zone()])
    }

    fn ready(&self, host: &str, kind: HostKind, origin: &str) {
        let mut state = HostState::started(kind, "example.com", origin);
        state.ready = true;
        if kind == HostKind::Media {
            state.bucket = Some("b".to_owned());
            state.path = Some("/a.ts".to_owned());
        }
        self.states.save(host, &state).expect("内存存储不会失败");
    }
}

fn star() -> DnsRecord {
    DnsRecord::proxied(RecordType::A, "*.example.com", "203.0.113.10")
}

fn www() -> DnsRecord {
    DnsRecord::proxied(RecordType::A, "www.example.com", "203.0.113.10")
}

fn best() -> Vec<(RecordType, String, bool)> {
    vec![(RecordType::Cname, PREFERRED.to_owned(), false)]
}

#[test]
fn switch_then_rollback_restores_the_original_record() {
    let world = World::new(&[star(), www()]);
    world.ready("www.example.com", HostKind::Web, "origin.example.com");
    world.service().switch("www.example.com").unwrap();
    assert_eq!(world.cloudflare.lines("www.example.com"), best());
    world.service().rollback("www.example.com").unwrap();
    assert_eq!(
        world.cloudflare.lines("www.example.com"),
        vec![(RecordType::A, "203.0.113.10".to_owned(), true)]
    );
}

#[test]
fn rollback_falls_back_to_the_wildcard_when_there_was_no_record() {
    let world = World::new(&[star()]);
    world.ready("www.example.com", HostKind::Web, "origin.example.com");
    world.service().switch("www.example.com").unwrap();
    world.service().rollback("www.example.com").unwrap();
    assert!(world.cloudflare.lines("www.example.com").is_empty());
}

#[test]
fn rollback_without_local_state_or_wildcard_uses_the_custom_origin() {
    let on_best = DnsRecord::dns_only(RecordType::Cname, "www.example.com", PREFERRED);
    let world = World::new(&[on_best]);
    world.cloudflare.add_custom_hostname_entry(CustomHostname {
        id: "h".to_owned(),
        hostname: "www.example.com".to_owned(),
        origin: Some("origin.example.com".to_owned()),
        status: "active".to_owned(),
        ssl_status: "active".to_owned(),
        ownership: None,
    });
    world.service().rollback("www.example.com").unwrap();
    assert_eq!(
        world.cloudflare.lines("www.example.com"),
        vec![(RecordType::Cname, "origin.example.com".to_owned(), true)]
    );
}

#[test]
fn media_switch_unbinds_the_bucket_and_rolls_back_without_rebinding() {
    let world = World::new(&[]);
    world.cloudflare.bind_bucket_for_test("b", "m.example.com");
    world
        .cloudflare
        .bind_bucket_for_test("b", "m-origin.example.com");
    world.cloudflare.add_connector(ConnectorRule::to_bucket(
        "m.example.com",
        "m-origin.example.com",
        None,
    ));
    world.ready("m.example.com", HostKind::Media, "m-origin.example.com");
    world.service().switch("m.example.com").unwrap();
    assert_eq!(world.cloudflare.lines("m.example.com"), best());
    assert_eq!(
        world.cloudflare.bucket_names("b"),
        vec!["m-origin.example.com"]
    );
    world.service().rollback("m.example.com").unwrap();
    assert_eq!(
        world.cloudflare.lines("m.example.com"),
        vec![(RecordType::Cname, "m-origin.example.com".to_owned(), true)]
    );
}

#[test]
fn media_still_remembers_the_binding_after_switching_twice() {
    let world = World::new(&[star()]);
    world.cloudflare.bind_bucket_for_test("b", "m.example.com");
    world.cloudflare.add_connector(ConnectorRule::to_bucket(
        "m.example.com",
        "m-origin.example.com",
        None,
    ));
    world.ready("m.example.com", HostKind::Media, "m-origin.example.com");
    for _ in 0..2 {
        world.service().switch("m.example.com").unwrap();
        world.service().rollback("m.example.com").unwrap();
    }
    let state = world.states.load("m.example.com").unwrap().unwrap();
    assert!(state.bound);
}

#[test]
fn switch_refuses_when_the_rehearsal_fails() {
    let mut world = World::new(&[star(), www()]);
    world.network.probe = Box::new(|_, address| {
        if address.is_some() {
            Probe {
                status: 403,
                cloudflare_error: "1000".to_owned(),
                ..Probe::default()
            }
        } else {
            good()
        }
    });
    world.ready("www.example.com", HostKind::Web, "origin.example.com");
    let failure = world.service().switch("www.example.com").unwrap_err();
    assert!(failure.to_string().contains("没有切换"));
    assert_eq!(
        world.cloudflare.lines("www.example.com"),
        vec![(RecordType::A, "203.0.113.10".to_owned(), true)]
    );
}

#[test]
fn switch_needs_preparation_first() {
    let world = World::new(&[www()]);
    let failure = world.service().switch("www.example.com").unwrap_err();
    assert!(failure.to_string().contains("先运行「准备」"));
}

#[test]
fn clean_rolls_back_first_while_on_the_preferred_line() {
    let world = World::new(&[star(), www()]);
    world.ready("www.example.com", HostKind::Web, "origin.example.com");
    world.service().switch("www.example.com").unwrap();
    world.service().clean("www.example.com", &NoPanel).unwrap();
    assert!(
        world
            .cloudflare
            .lines("www.example.com")
            .iter()
            .all(|(_, content, _)| content != PREFERRED && content != "origin.example.com"),
        "{:?}",
        world.cloudflare.lines("www.example.com")
    );
    assert!(world.states.load("www.example.com").unwrap().is_none());
}

#[test]
fn clean_rebinds_media_and_removes_what_preparation_added() {
    let world = World::new(&[star()]);
    world.cloudflare.bind_bucket_for_test("b", "m.example.com");
    world
        .cloudflare
        .bind_bucket_for_test("b", "m-origin.example.com");
    world.cloudflare.add_connector(ConnectorRule::to_bucket(
        "m.example.com",
        "m-origin.example.com",
        None,
    ));
    world.ready("m.example.com", HostKind::Media, "m-origin.example.com");
    world.service().switch("m.example.com").unwrap();
    world.service().rollback("m.example.com").unwrap();
    world.service().clean("m.example.com", &NoPanel).unwrap();
    assert_eq!(world.cloudflare.bucket_names("b"), vec!["m.example.com"]);
    assert!(world.cloudflare.connectors().is_empty());
    assert!(world.states.load("m.example.com").unwrap().is_none());
}

#[test]
fn known_hosts_include_records_already_on_the_preferred_line() {
    let manual = DnsRecord::dns_only(RecordType::Cname, "old.example.com", PREFERRED);
    let world = World::new(&[manual]);
    world.ready("www.example.com", HostKind::Web, "origin.example.com");
    let hosts: Vec<String> = world
        .service()
        .known_hosts()
        .unwrap()
        .into_iter()
        .map(|known| known.host)
        .collect();
    assert_eq!(hosts, vec!["old.example.com", "www.example.com"]);
}

// ---------------------------------------------------------------- 面板

struct FakePanel {
    sites: Vec<(PanelSite, RefCell<Vec<String>>)>,
}

impl Panel for FakePanel {
    fn name(&self) -> &str {
        "测试面板"
    }
    fn sites(&self) -> Result<Vec<PanelSite>, PanelError> {
        Ok(self.sites.iter().map(|(site, _)| site.clone()).collect())
    }
    fn domains(&self, site: &PanelSite) -> Result<Vec<String>, PanelError> {
        let (_, domains) = self
            .sites
            .iter()
            .find(|(found, _)| found.id == site.id)
            .ok_or_else(|| PanelError("没有这个网站".to_owned()))?;
        Ok(domains.borrow().clone())
    }
    fn add_domain(&self, site: &PanelSite, domain: &str) -> Result<(), PanelError> {
        if let Some((_, domains)) = self.sites.iter().find(|(found, _)| found.id == site.id) {
            domains.borrow_mut().push(domain.to_owned());
        }
        Ok(())
    }
    fn create_site(&self, _domain: &str, _proxy: Option<&str>) -> Result<PanelSite, PanelError> {
        Err(PanelError("测试面板不能建站".to_owned()))
    }
    fn enable_https(
        &self,
        _site: &PanelSite,
        _certificate: &OriginCertificate,
    ) -> Result<(), PanelError> {
        Ok(())
    }
    fn delete_site(&self, _site: &PanelSite) -> Result<(), PanelError> {
        Ok(())
    }
}

fn panel_with(site_name: &str, domains: &[&str]) -> FakePanel {
    let site = PanelSite {
        id: 7,
        name: site_name.to_owned(),
    };
    let names = domains.iter().map(|domain| (*domain).to_owned()).collect();
    FakePanel {
        sites: vec![(site, RefCell::new(names))],
    }
}

#[test]
fn add_origin_adds_once_to_the_site_that_serves_the_host() {
    let panel = panel_with("www.example.com", &["www.example.com"]);
    let site = add_origin(&panel, "www.example.com", "origin.example.com").unwrap();
    assert_eq!(site, "www.example.com");
    add_origin(&panel, "www.example.com", "origin.example.com").unwrap();
    let domains = panel.domains(&panel.sites().unwrap()[0]).unwrap();
    assert_eq!(domains, vec!["www.example.com", "origin.example.com"]);
}

#[test]
fn add_origin_accepts_a_wildcard_site() {
    let panel = panel_with("example", &["*.example.com"]);
    assert_eq!(
        add_origin(&panel, "shop.example.com", "origin.example.com").unwrap(),
        "example"
    );
}

#[test]
fn add_origin_reports_a_missing_site() {
    let panel = panel_with("other.org", &["other.org"]);
    let error = add_origin(&panel, "www.example.com", "origin.example.com").unwrap_err();
    assert!(error.0.contains("没有找到"));
}

struct NoPanel;

impl PanelProvider for NoPanel {
    fn panel_for(
        &self,
        _source: &[String],
        _choice: &PanelChoice,
    ) -> Result<Option<Box<dyn Panel>>, Failure> {
        Ok(None)
    }
}

#[test]
fn prepare_web_creates_origin_hostname_and_delegation() {
    let world = World::new(&[star(), www()]);
    let request = yx_core::AddRequest::Web("www.example.com".parse().unwrap());
    let added = world.service().add_all(&[request]);
    assert_eq!(added[0].result, Ok(()));
    let planned = world.states.load("www.example.com").unwrap().unwrap();
    assert_eq!(planned.source, vec!["203.0.113.10"]);
    assert_eq!(planned.origin, "origin.example.com");
    assert!(!planned.ready);
    let outcomes = world
        .service()
        .prepare_all(&["www.example.com".to_owned()], &NoPanel);
    assert_eq!(outcomes[0].result, Ok(()), "{:?}", world.ui.log.borrow());
    assert_eq!(
        world.cloudflare.lines("origin.example.com"),
        vec![(RecordType::A, "203.0.113.10".to_owned(), true)]
    );
    assert_eq!(
        world.cloudflare.lines("_acme-challenge.www.example.com"),
        vec![(
            RecordType::Cname,
            "www.example.com.0123456789abcdef.dcv.cloudflare.com".to_owned(),
            false
        )]
    );
    assert!(world.states.load("www.example.com").unwrap().unwrap().ready);
}

#[test]
fn edited_config_wins_over_the_defaults() {
    let world = World::new(&[star(), www()]);
    let request = yx_core::AddRequest::Web("www.example.com".parse().unwrap());
    let _ = world.service().add_all(&[request]);
    let mut state = world.states.load("www.example.com").unwrap().unwrap();
    state.source = vec!["203.0.113.99".to_owned()];
    state.origin = "back.example.com".to_owned();
    world.states.save("www.example.com", &state).unwrap();
    let outcomes = world
        .service()
        .prepare_all(&["www.example.com".to_owned()], &NoPanel);
    assert_eq!(outcomes[0].result, Ok(()), "{:?}", world.ui.log.borrow());
    assert_eq!(
        world.cloudflare.lines("back.example.com"),
        vec![(RecordType::A, "203.0.113.99".to_owned(), true)]
    );
    assert!(world.cloudflare.lines("origin.example.com").is_empty());
}

#[test]
fn edited_origin_that_is_taken_stops_before_changing_anything() {
    let taken = DnsRecord::proxied(RecordType::A, "back.example.com", "198.51.100.7");
    let world = World::new(&[star(), www(), taken]);
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Web("www.example.com".parse().unwrap())]);
    let mut state = world.states.load("www.example.com").unwrap().unwrap();
    state.origin = "back.example.com".to_owned();
    world.states.save("www.example.com", &state).unwrap();
    let outcomes = world
        .service()
        .prepare_all(&["www.example.com".to_owned()], &NoPanel);
    let failure = outcomes[0].result.clone().unwrap_err();
    assert!(failure.to_string().contains("已有别的解析"));
    assert!(world.cloudflare.custom_hostname_names().is_empty());
}

#[test]
fn default_origin_moves_aside_when_origin_points_elsewhere() {
    let shared = DnsRecord::proxied(RecordType::A, "origin.example.com", "198.51.100.7");
    let world = World::new(&[star(), www(), shared]);
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Web("www.example.com".parse().unwrap())]);
    let state = world.states.load("www.example.com").unwrap().unwrap();
    assert_eq!(state.origin, "origin-www.example.com");
}

/// 一个会建站、会开 HTTPS 的面板:记下做过的事。
#[derive(Default)]
struct BuildingPanel {
    sites: RefCell<Vec<(PanelSite, Vec<String>)>>,
    https: RefCell<Vec<(u64, String)>>,
}

/// 测试里共享同一个面板。
struct SharedPanel(Rc<BuildingPanel>);

impl Panel for SharedPanel {
    fn name(&self) -> &str {
        "测试面板"
    }
    fn sites(&self) -> Result<Vec<PanelSite>, PanelError> {
        Ok(self
            .0
            .sites
            .borrow()
            .iter()
            .map(|(site, _)| site.clone())
            .collect())
    }
    fn domains(&self, site: &PanelSite) -> Result<Vec<String>, PanelError> {
        Ok(self
            .0
            .sites
            .borrow()
            .iter()
            .find(|(found, _)| found.id == site.id)
            .map(|(_, domains)| domains.clone())
            .unwrap_or_default())
    }
    fn add_domain(&self, site: &PanelSite, domain: &str) -> Result<(), PanelError> {
        for (found, domains) in self.0.sites.borrow_mut().iter_mut() {
            if found.id == site.id {
                domains.push(domain.to_owned());
            }
        }
        Ok(())
    }
    fn create_site(&self, domain: &str, _proxy: Option<&str>) -> Result<PanelSite, PanelError> {
        let site = PanelSite {
            id: 9,
            name: domain.to_owned(),
        };
        self.0
            .sites
            .borrow_mut()
            .push((site.clone(), vec![domain.to_owned()]));
        Ok(site)
    }
    fn enable_https(
        &self,
        site: &PanelSite,
        certificate: &OriginCertificate,
    ) -> Result<(), PanelError> {
        self.0
            .https
            .borrow_mut()
            .push((site.id, certificate.certificate.clone()));
        Ok(())
    }
    fn delete_site(&self, site: &PanelSite) -> Result<(), PanelError> {
        self.0
            .sites
            .borrow_mut()
            .retain(|(found, _)| found.id != site.id);
        Ok(())
    }
}

struct Building(Rc<BuildingPanel>);

impl PanelProvider for Building {
    fn panel_for(
        &self,
        _source: &[String],
        _choice: &PanelChoice,
    ) -> Result<Option<Box<dyn Panel>>, Failure> {
        Ok(Some(Box::new(SharedPanel(Rc::clone(&self.0)))))
    }
}

#[test]
fn new_domain_gets_a_site_with_both_names_and_an_origin_certificate() {
    let world = World::new(&[]);
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Web("www.example.com".parse().unwrap())]);
    let mut state = world.states.load("www.example.com").unwrap().unwrap();
    assert!(state.source.is_empty(), "没有解析时认不出源站");
    state.source = vec!["203.0.113.10".to_owned()];
    world.states.save("www.example.com", &state).unwrap();
    let panel = Rc::new(BuildingPanel::default());
    let outcomes = world.service().prepare_all(
        &["www.example.com".to_owned()],
        &Building(Rc::clone(&panel)),
    );
    assert_eq!(outcomes[0].result, Ok(()), "{:?}", world.ui.log.borrow());
    let sites = panel.sites.borrow();
    assert_eq!(sites[0].1, vec!["www.example.com", "origin.example.com"]);
    assert_eq!(
        panel.https.borrow()[0],
        (9, "CERT www.example.com,origin.example.com".to_owned())
    );
}

#[test]
fn clean_deletes_the_site_the_tool_created() {
    let world = World::new(&[]);
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Web("www.example.com".parse().unwrap())]);
    let mut state = world.states.load("www.example.com").unwrap().unwrap();
    state.source = vec!["203.0.113.10".to_owned()];
    world.states.save("www.example.com", &state).unwrap();
    let panel = Rc::new(BuildingPanel::default());
    let panels = Building(Rc::clone(&panel));
    let _ = world
        .service()
        .prepare_all(&["www.example.com".to_owned()], &panels);
    assert!(
        world
            .states
            .load("www.example.com")
            .unwrap()
            .unwrap()
            .created_site
            .is_some()
    );
    assert_eq!(world.cloudflare.certificates().len(), 1);
    world.service().clean("www.example.com", &panels).unwrap();
    assert!(world.cloudflare.certificates().is_empty());
    assert!(
        panel.sites.borrow().is_empty(),
        "{:?}",
        world.ui.log.borrow()
    );
}

#[test]
fn hosts_set_up_by_hand_are_recognized_from_cloudflare() {
    let world = World::new(&[
        DnsRecord::dns_only(RecordType::Cname, "www.example.com", PREFERRED),
        DnsRecord::dns_only(RecordType::Cname, "m.example.com", PREFERRED),
        DnsRecord::proxied(RecordType::A, "origin.example.com", "203.0.113.10"),
    ]);
    world.cloudflare.add_custom_hostname_entry(CustomHostname {
        id: "h".to_owned(),
        hostname: "www.example.com".to_owned(),
        origin: Some("origin.example.com".to_owned()),
        status: "active".to_owned(),
        ssl_status: "active".to_owned(),
        ownership: None,
    });
    world
        .cloudflare
        .bind_bucket_for_test("b", "m-origin.example.com");
    world.cloudflare.add_connector(ConnectorRule::to_bucket(
        "m.example.com",
        "m-origin.example.com",
        None,
    ));
    world
        .cloudflare
        .put_object("a", "b", "sample.mp4", "video")
        .unwrap();
    world.service().known_hosts().unwrap();
    let web = world.states.load("www.example.com").unwrap().unwrap();
    assert_eq!(web.kind, HostKind::Web);
    assert_eq!(web.origin, "origin.example.com");
    assert_eq!(web.source, vec!["203.0.113.10".to_owned()]);
    assert!(web.ready);
    let media = world.states.load("m.example.com").unwrap().unwrap();
    assert_eq!(media.kind, HostKind::Media);
    assert_eq!(media.bucket.as_deref(), Some("b"));
    assert_eq!(media.path.as_deref(), Some("/sample.mp4"));
    assert!(media.ready && media.bound);
    world.service().rollback("m.example.com").unwrap();
    world.service().clean("m.example.com", &NoPanel).unwrap();
    assert!(world.states.load("m.example.com").unwrap().is_none());
}

#[test]
fn empty_bucket_gets_a_probe_file_that_clean_removes() {
    let world = World::new(&[]);
    world.cloudflare.bind_bucket_for_test("b", "m.example.com");
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Media("m.example.com".parse().unwrap())]);
    let state = world.states.load("m.example.com").unwrap().unwrap();
    assert_eq!(state.bucket.as_deref(), Some("b"));
    assert_eq!(state.path, None);
    let _ = world
        .service()
        .prepare_all(&["m.example.com".to_owned()], &NoPanel);
    let state = world.states.load("m.example.com").unwrap().unwrap();
    let key = state.probe_object.clone().expect("放了演练文件");
    assert_eq!(state.path.as_deref(), Some(format!("/{key}").as_str()));
    assert_eq!(world.cloudflare.objects_in("b"), vec![key]);
    world.service().clean("m.example.com", &NoPanel).unwrap();
    assert!(
        world.cloudflare.objects_in("b").is_empty(),
        "{:?}",
        world.ui.log.borrow()
    );
}

#[test]
fn switch_prepares_unready_hosts_first() {
    let world = World::new(&[star()]);
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Web("www.example.com".parse().unwrap())]);
    let mut state = world.states.load("www.example.com").unwrap().unwrap();
    state.source = vec!["203.0.113.10".to_owned()];
    state.panel = PanelChoice::Manual;
    world.states.save("www.example.com", &state).unwrap();
    let outcomes = world
        .service()
        .switch_all(&["www.example.com".to_owned()], &NoPanel);
    assert!(
        outcomes.iter().all(|outcome| outcome.result.is_ok()),
        "{:?}",
        world.ui.log.borrow()
    );
    assert!(world.states.load("www.example.com").unwrap().unwrap().ready);
    assert_eq!(
        world.cloudflare.lines("www.example.com"),
        vec![(RecordType::Cname, PREFERRED.to_owned(), false)]
    );
}

#[test]
fn clean_after_switch_leaves_no_record_on_a_new_media_domain() {
    let world = World::new(&[]);
    world
        .cloudflare
        .put_object("a", "b", "sample.mp4", "video")
        .unwrap();
    world
        .cloudflare
        .bind_bucket_for_test("b", "keep.example.com");
    let _ = world
        .service()
        .add_all(&[yx_core::AddRequest::Media("m.example.com".parse().unwrap())]);
    let outcomes = world
        .service()
        .switch_all(&["m.example.com".to_owned()], &NoPanel);
    assert!(
        outcomes.iter().all(|outcome| outcome.result.is_ok()),
        "{:?}",
        world.ui.log.borrow()
    );
    world.service().clean("m.example.com", &NoPanel).unwrap();
    assert!(
        world.cloudflare.lines("m.example.com").is_empty(),
        "{:?}",
        world.cloudflare.lines("m.example.com")
    );
}
