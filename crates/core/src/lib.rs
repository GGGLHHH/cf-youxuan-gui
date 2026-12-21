//! 单域名优选的核心:领域类型、端口和用例。不认识任何网络库、界面库。

mod bucket_domain;
mod carrier_address;
mod cloudflare_api;
mod connector_rule;
mod custom_hostname;
mod dns_record;
mod failure;
mod host_name;
mod host_report;
mod host_state;
mod in_memory_cloudflare;
mod in_memory_state_store;
mod media_url;
mod network;
mod origin_certificate;
mod panel;
mod panel_choice;
mod preferred_line_service;
mod probe;
mod proxy_address;
mod record_type;
mod secret_store;
mod site_choice;
mod state_store;
mod ui;
mod update;
mod waf_rule;
mod zone;

pub use bucket_domain::BucketDomain;
pub use carrier_address::{CARRIERS, CarrierAddress, preferred_addresses};
pub use cloudflare_api::{CloudflareApi, CloudflareError};
pub use connector_rule::ConnectorRule;
pub use custom_hostname::{CustomHostname, FallbackOrigin, OwnershipCheck};
pub use dns_record::{DnsRecord, MARK};
pub use failure::Failure;
pub use host_name::{HostName, InvalidHostName};
pub use host_report::{CarrierResult, HostReport, Line};
pub use host_state::{HostKind, HostState};
pub use in_memory_cloudflare::InMemoryCloudflare;
pub use in_memory_state_store::InMemoryStateStore;
pub use media_url::{InvalidMediaUrl, MediaUrl};
pub use network::{Network, NetworkError};
pub use origin_certificate::OriginCertificate;
pub use panel::{
    Panel, PanelError, PanelProvider, PanelSite, add_origin, ensure_domains, find_site,
};
pub use panel_choice::PanelChoice;
pub use preferred_line_service::{
    AddRequest, HostOutcome, KnownHost, PreferredLineService, ServicePorts,
};
pub use probe::{Probe, cloudflare_error_of};
pub use proxy_address::{InvalidProxyAddress, ProxyAddress};
pub use record_type::RecordType;
pub use secret_store::{InMemorySecretStore, SecretStore, SecretStoreError};
pub use site_choice::SiteChoice;
pub use state_store::{StateStore, StoreError};
pub use ui::Ui;
pub use update::{InvalidVersion, Release, ReleaseAsset, Version};
pub use waf_rule::{Ruleset, WafRule};
pub use zone::Zone;
