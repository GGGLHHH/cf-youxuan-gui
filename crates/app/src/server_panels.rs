use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yx_adapters::{
    BtPanel, KeyringSecretStore, OnePanel, PanelKind, ServerConnection, ServerEntry, SshAuth,
    SshError, SshLogin, SshSession, SshTarget,
};
use yx_core::{Failure, Panel, PanelChoice, PanelProvider, SecretStore, Ui};

use crate::gui_ui::GuiUi;

/// 「我自己去面板里加」。
const MANUAL: &str = "不用接口，我自己到面板里加";

/// 按源站地址找服务器、连上它的面板。同一组源站地址只问一次。
pub struct ServerPanels<'a> {
    servers: Vec<ServerEntry>,
    known_hosts: PathBuf,
    ui: &'a GuiUi,
    chosen: RefCell<BTreeMap<String, Option<usize>>>,
}

impl<'a> ServerPanels<'a> {
    #[must_use]
    pub fn new(servers: Vec<ServerEntry>, known_hosts: &Path, ui: &'a GuiUi) -> Self {
        Self {
            servers,
            known_hosts: known_hosts.to_path_buf(),
            ui,
            chosen: RefCell::new(BTreeMap::new()),
        }
    }

    fn pick(&self, source: &[String]) -> Option<usize> {
        let key = source.join(",");
        if let Some(index) = self.chosen.borrow().get(&key) {
            return *index;
        }
        let matched = self.servers.iter().position(|server| {
            server
                .addresses
                .iter()
                .any(|address| source.contains(address))
        });
        let index = matched.or_else(|| {
            if self.servers.is_empty() {
                return None;
            }
            let mut options: Vec<String> = self
                .servers
                .iter()
                .map(|server| server.name.clone())
                .collect();
            options.push(MANUAL.to_owned());
            let title = format!("源站 {} 在哪台服务器上？", source.join("、"));
            self.ui
                .choose(&title, &options)
                .filter(|index| *index < self.servers.len())
        });
        self.chosen.borrow_mut().insert(key, index);
        index
    }
}

impl PanelProvider for ServerPanels<'_> {
    fn panel_for(
        &self,
        source: &[String],
        choice: &PanelChoice,
    ) -> Result<Option<Box<dyn Panel>>, Failure> {
        let picked = match choice {
            PanelChoice::Manual => None,
            PanelChoice::Server(name) => {
                self.servers.iter().position(|server| &server.name == name)
            }
            PanelChoice::Auto => self.pick(source),
        };
        let Some(index) = picked else {
            return Ok(None);
        };
        let Some(server) = self.servers.get(index) else {
            return Ok(None);
        };
        let opened = match open_panel(server, &KeyringSecretStore, &self.known_hosts, None) {
            Err(SshError::UnknownHost { fingerprint }) => {
                let question = format!(
                    "第一次连接 {}，服务器指纹是 {fingerprint}。确认是你的服务器吗？",
                    server.name
                );
                if !self.ui.confirm(&question) {
                    self.ui.warn("没有确认服务器指纹");
                    return Ok(None);
                }
                open_panel(
                    server,
                    &KeyringSecretStore,
                    &self.known_hosts,
                    Some(&fingerprint),
                )
            }
            other => other,
        };
        match opened {
            Ok(panel) => Ok(Some(panel)),
            Err(error) => {
                self.ui.warn(&error.to_string());
                Ok(None)
            }
        }
    }
}

/// 按保存的设置连上一台服务器的面板。
///
/// # Errors
/// 密钥没存、连不上、第一次连接要确认指纹([`SshError::UnknownHost`])。
pub fn open_panel(
    server: &ServerEntry,
    secrets: &dyn SecretStore,
    known_hosts: &Path,
    trust: Option<&str>,
) -> Result<Box<dyn Panel>, SshError> {
    let secret = |part: &str| -> Result<Option<String>, SshError> {
        secrets
            .get(&server.secret_key(part))
            .map_err(|error| SshError::Failed(error.to_string()))
    };
    let missing = |what: &str| {
        SshError::Failed(format!(
            "{} 的{what}没有保存，请到「设置」里重新填写这台服务器",
            server.name
        ))
    };
    match &server.connection {
        ServerConnection::Api { url } => {
            let key = secret("api")?.ok_or_else(|| missing("面板 API 密钥"))?;
            Ok(match server.panel {
                PanelKind::Bt => Box::new(BtPanel::new_direct(url, &key)),
                PanelKind::OnePanel => Box::new(OnePanel::new_direct(url, &key)),
            })
        }
        ServerConnection::Ssh {
            host,
            port,
            user,
            login,
        } => {
            let auth = match login {
                SshLogin::Password => {
                    SshAuth::Password(secret("password")?.ok_or_else(|| missing("SSH 密码"))?)
                }
                SshLogin::Key => SshAuth::Key {
                    pem: secret("key")?.ok_or_else(|| missing("SSH 私钥"))?,
                    passphrase: secret("passphrase")?,
                },
            };
            let target = SshTarget {
                host: host.clone(),
                port: *port,
                user: user.clone(),
            };
            let session = SshSession::connect(&target, &auth, known_hosts, trust)?;
            let panel: Box<dyn Panel> = match server.panel {
                PanelKind::Bt => Box::new(
                    BtPanel::try_new_over_ssh(session)
                        .map_err(|error| SshError::Failed(error.0))?,
                ),
                PanelKind::OnePanel => Box::new(
                    OnePanel::try_new_over_ssh(session)
                        .map_err(|error| SshError::Failed(error.0))?,
                ),
            };
            Ok(panel)
        }
    }
}
