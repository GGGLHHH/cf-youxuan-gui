use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use async_channel::Sender;
use yx_adapters::{CloudflareClient, DohNetwork, FileStateStore, ServerEntry, known_hosts_file};
use yx_core::{
    AddRequest, CloudflareApi as _, PreferredLineService, ServicePorts, Ui as _,
    preferred_addresses,
};

use crate::gui_ui::{GuiUi, UiEvent};
use crate::server_panels::ServerPanels;

/// 一次在后台做的事。
#[derive(Clone, Debug)]
pub enum Job {
    /// 列出域名并逐个检查。
    Refresh,
    Check(Vec<String>),
    /// 添加:只读地认出默认配置。
    Add(Vec<AddRequest>),
    Prepare(Vec<String>),
    Switch(Vec<String>),
    Rollback(Vec<String>),
    Clean(Vec<String>),
}

impl Job {
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Refresh => "刷新",
            Self::Check(_) => "检查",
            Self::Add(_) => "添加",
            Self::Prepare(_) => "准备",
            Self::Switch(_) => "上优选",
            Self::Rollback(_) => "退回",
            Self::Clean(_) => "清除",
        }
    }
}

/// 后台要用的设置。
#[derive(Clone, Debug)]
pub struct JobSetup {
    pub token: String,
    pub preferred: String,
    pub servers: Vec<ServerEntry>,
    pub folder: PathBuf,
}

/// 开一个线程做 `job`,进度发到 `events`,做完发 [`UiEvent::Done`]。
pub fn start(job: Job, setup: JobSetup, events: Sender<UiEvent>, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        let ui = GuiUi::new(events, cancel);
        run(&job, &setup, &ui);
        ui.send(UiEvent::Done);
    });
}

fn run(job: &Job, setup: &JobSetup, ui: &GuiUi) {
    let cloudflare = CloudflareClient::new(&setup.token);
    let network = DohNetwork::new();
    let states = FileStateStore::in_folder(&setup.folder);
    let zones = match cloudflare.zones() {
        Ok(zones) => zones,
        Err(error) => return ui.fail(&format!("读取 Cloudflare 域名失败：{error}")),
    };
    let addresses = match preferred_addresses(&network, &setup.preferred) {
        Ok(addresses) => addresses,
        Err(error) => return ui.fail(&error.0),
    };
    let ports = ServicePorts {
        cloudflare: &cloudflare,
        network: &network,
        states: &states,
        ui,
    };
    let service = PreferredLineService::new(ports, &setup.preferred, addresses, zones);
    let panels = ServerPanels::new(setup.servers.clone(), &known_hosts_file(&setup.folder), ui);
    let hosts = match job {
        Job::Refresh => match service.known_hosts() {
            Ok(known) => {
                let hosts: Vec<String> = known.iter().map(|known| known.host.clone()).collect();
                ui.send(UiEvent::Hosts(known));
                check(&service, ui, &hosts);
                return;
            }
            Err(error) => return ui.fail(&error.to_string()),
        },
        Job::Check(hosts) => return check(&service, ui, hosts),
        Job::Add(requests) => {
            let outcomes = service.add_all(requests);
            let added: Vec<String> = outcomes
                .iter()
                .filter(|outcome| outcome.result.is_ok())
                .map(|outcome| outcome.host.clone())
                .collect();
            ui.send(UiEvent::Outcomes(outcomes));
            added
        }
        Job::Prepare(hosts) => {
            ui.send(UiEvent::Outcomes(service.prepare_all(hosts, &panels)));
            hosts.clone()
        }
        Job::Switch(hosts) => {
            ui.send(UiEvent::Outcomes(service.switch_all(hosts, &panels)));
            hosts.clone()
        }
        Job::Rollback(hosts) => {
            ui.send(UiEvent::Outcomes(service.rollback_all(hosts)));
            hosts.clone()
        }
        Job::Clean(hosts) => {
            ui.send(UiEvent::Outcomes(service.clean_all(hosts, &panels)));
            hosts.clone()
        }
    };
    if let Ok(known) = service.known_hosts() {
        ui.send(UiEvent::Hosts(known));
    }
    check(&service, ui, &hosts);
}

fn check(service: &PreferredLineService<'_>, ui: &GuiUi, hosts: &[String]) {
    for host in hosts {
        match service.look(host) {
            Ok(report) => ui.send(UiEvent::Report(report)),
            Err(error) => ui.fail(&format!("{host}:{error}")),
        }
    }
}
