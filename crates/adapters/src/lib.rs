//! 核心端口的实现:Cloudflare 接口、DNS 和访问探测、本机存储、SSH、服务器面板。

mod app_settings;
mod bt_panel;
mod cloudflare_client;
mod doh_network;
mod file_state_store;
mod github_updates;
mod hex;
mod keyring_secret_store;
mod one_panel;
mod panel_transport;
mod ssh_session;

pub use app_settings::{AppSettings, PanelKind, ServerConnection, ServerEntry, SshLogin};
pub use bt_panel::BtPanel;
pub use cloudflare_client::{CloudflareClient, Grant, Need, TokenPermission};
pub use doh_network::DohNetwork;
pub use file_state_store::FileStateStore;
pub use github_updates::{GithubUpdates, UpdateError, clean_leftovers, install};
pub use keyring_secret_store::KeyringSecretStore;
pub use one_panel::OnePanel;
pub use panel_transport::PanelTransport;
pub use ssh_session::{SshAuth, SshError, SshSession, SshTarget, known_hosts_file};
