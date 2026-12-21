use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, EventEmitter,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use yx_adapters::{
    AppSettings, CloudflareClient, DohNetwork, FileStateStore, Grant, KeyringSecretStore, Need,
    PanelKind, ServerConnection, ServerEntry, SshError, SshLogin, TokenPermission,
    known_hosts_file,
};
use yx_core::{
    CloudflareApi as _, CloudflareError, HostName, InMemorySecretStore, SecretStore as _,
    preferred_addresses,
};

use crate::help_text::{
    BT_API_STEPS, IP_STEP, ONE_PANEL_API_STEPS, PANEL_URL_HINT, SAAS_NOTE, SSH_NOTE, TOKEN_PAGE,
    TOKEN_PERMISSIONS, TOKEN_STEPS,
};
use crate::server_panels::open_panel;

/// 一个令牌能做什么。
#[derive(Clone, Copy, Debug)]
struct Usage {
    web: bool,
    media: bool,
    missing: usize,
}

impl Usage {
    fn of(permissions: &[TokenPermission]) -> Self {
        let lacks = |need: Need| {
            permissions
                .iter()
                .any(|permission| permission.needed_for == need && permission.grant == Grant::No)
        };
        let web = !lacks(Need::Always);
        Self {
            web,
            media: web && !lacks(Need::MediaOnly),
            missing: permissions
                .iter()
                .filter(|permission| permission.grant == Grant::No)
                .count(),
        }
    }
}

fn usage_tag(label: &str, usable: bool) -> Tag {
    let tag = if usable {
        Tag::success()
    } else {
        Tag::danger()
    };
    tag.small()
        .outline()
        .child(format!("{label}{}", if usable { "可用" } else { "不可用" }))
}

/// 表单现在在编辑什么。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Editing {
    Closed,
    New,
    /// 已保存的一项,值是它原来的名称。
    Existing(String),
}

/// 检查完权限后要不要保存账号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saving {
    /// 检查通过就保存(新账号,或给已有账号换令牌)。
    Store,
    CheckOnly,
}

/// 设置改了并已保存,主界面要重新读。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsChanged {
    /// 账号或当前账号变了:域名列表要重读。
    Accounts,
    /// 优选域名变了:域名列表要重读。
    Preferred,
    Servers,
}

/// 一个设置分区的状态行。
#[derive(Clone, Debug, Default)]
struct Status {
    busy: bool,
    text: String,
    failed: bool,
}

impl Status {
    fn busy(text: &str) -> Self {
        Self {
            busy: true,
            text: text.to_owned(),
            failed: false,
        }
    }
    fn done(text: &str) -> Self {
        Self {
            busy: false,
            text: text.to_owned(),
            failed: false,
        }
    }
    fn failed(text: &str) -> Self {
        Self {
            busy: false,
            text: text.to_owned(),
            failed: true,
        }
    }
}

/// 一台服务器填好的密钥:(`password` / `key` / `passphrase` / `api`, 值)。
#[derive(Clone)]
struct ServerSecret {
    part: &'static str,
    value: String,
}

/// 设置页:Cloudflare 账号、优选域名、服务器。
pub struct SettingsView {
    store: FileStateStore,
    settings: AppSettings,
    account_name: Entity<InputState>,
    account_token: Entity<InputState>,
    /// 账号列表的状态:检查、切换、删除。
    account_status: Status,
    /// 添加账号表单的状态。
    form_status: Status,
    account_edit: Editing,
    server_edit: Editing,
    /// 正在编辑的服务器已经存了私钥。
    stored_key: bool,
    /// 本机公网 IP,面板白名单要填它。
    public_ip: Option<String>,
    /// 每个账号最近一次检查出的权限。
    permissions: BTreeMap<String, Vec<TokenPermission>>,
    /// 权限表现在显示哪个账号。
    shown: Option<String>,
    preferred: Entity<InputState>,
    preferred_status: Status,
    server_name: Entity<InputState>,
    server_panel: Entity<SelectState<Vec<SharedString>>>,
    server_via: Entity<SelectState<Vec<SharedString>>>,
    ssh_host: Entity<InputState>,
    ssh_port: Entity<InputState>,
    ssh_user: Entity<InputState>,
    ssh_login: Entity<SelectState<Vec<SharedString>>>,
    ssh_password: Entity<InputState>,
    ssh_key: Entity<TextareaState>,
    ssh_passphrase: Entity<InputState>,
    panel_url: Entity<InputState>,
    panel_key: Entity<InputState>,
    server_status: Status,
}

impl EventEmitter<SettingsChanged> for SettingsView {}

fn choice(
    options: &[&str],
    window: &mut Window,
    cx: &mut Context<SelectState<Vec<SharedString>>>,
) -> SelectState<Vec<SharedString>> {
    let items: Vec<SharedString> = options
        .iter()
        .map(|option| SharedString::from((*option).to_owned()))
        .collect();
    SelectState::new(items, Some(IndexPath::default()), window, cx)
}

impl SettingsView {
    pub fn new(store: FileStateStore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = store.load_settings().unwrap_or_default();
        let lookup = cx.background_spawn(async { DohNetwork::new().public_ip() });
        cx.spawn(async move |this, cx| {
            let ip = lookup.await;
            let _ = this.update(cx, |view, cx| {
                view.public_ip = ip;
                cx.notify();
            });
        })
        .detach();
        let preferred_value = if settings.preferred.is_empty() {
            "cf.090227.xyz".to_owned()
        } else {
            settings.preferred.clone()
        };
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let secret = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(true)
            })
        };
        Self {
            account_name: input("如：公司", window, cx),
            account_token: secret("API 令牌", window, cx),
            account_status: Status::default(),
            form_status: Status::default(),
            account_edit: Editing::Closed,
            server_edit: Editing::Closed,
            stored_key: false,
            public_ip: None,
            permissions: BTreeMap::new(),
            shown: None,
            preferred: cx.new(|cx| InputState::new(window, cx).default_value(preferred_value)),
            preferred_status: Status::default(),
            server_name: input("如：香港 1", window, cx),
            server_panel: cx.new(|cx| choice(&["宝塔", "1Panel"], window, cx)),
            server_via: cx.new(|cx| choice(&["面板地址（推荐）", "SSH"], window, cx)),
            ssh_host: input("服务器 IP", window, cx),
            ssh_port: cx.new(|cx| InputState::new(window, cx).default_value("22")),
            ssh_user: cx.new(|cx| InputState::new(window, cx).default_value("root")),
            ssh_login: cx.new(|cx| choice(&["密码", "私钥"], window, cx)),
            ssh_password: secret("SSH 密码", window, cx),
            ssh_key: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(6)
                    .placeholder("粘贴完整私钥")
            }),
            ssh_passphrase: secret("私钥密码（可选）", window, cx),
            panel_url: input("https://1.2.3.4:8888", window, cx),
            panel_key: secret("面板 API 密钥", window, cx),
            server_status: Status::default(),
            store,
            settings,
        }
    }

    fn text(state: &Entity<InputState>, cx: &Context<Self>) -> String {
        state.read(cx).value().trim().to_owned()
    }

    fn selected(state: &Entity<SelectState<Vec<SharedString>>>, cx: &Context<Self>) -> usize {
        state
            .read(cx)
            .selected_index(cx)
            .map_or(0, |index| index.row)
    }

    fn save(&mut self, change: SettingsChanged, cx: &mut Context<Self>) -> Result<(), String> {
        self.store
            .save_settings(&self.settings)
            .map_err(|error| error.to_string())?;
        cx.emit(change);
        Ok(())
    }

    // ------------------------------------------------------------ 账号

    /// 「检查并保存」:新账号或正在编辑的账号,检查权限通过才保存。
    fn check_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = Self::text(&self.account_name, cx);
        let token = Self::text(&self.account_token, cx);
        let original = match &self.account_edit {
            Editing::Existing(original) => Some(original.clone()),
            Editing::New | Editing::Closed => None,
        };
        let status = if name.is_empty() {
            Some("名称必填")
        } else if token.is_empty() {
            Some("API 令牌必填")
        } else if original.as_deref() != Some(name.as_str())
            && self.settings.accounts.contains(&name)
        {
            Some("已有同名账号")
        } else {
            None
        };
        if let Some(status) = status {
            self.form_status = Status::failed(status);
            return cx.notify();
        }
        self.run_permission_check(name, token, Saving::Store, window, cx);
    }

    fn open_new_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.account_edit = Editing::New;
        self.form_status = Status::default();
        self.account_name
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.account_token
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn close_account_form(&mut self, cx: &mut Context<Self>) {
        self.account_edit = Editing::Closed;
        self.form_status = Status::default();
        cx.notify();
    }
    /// 点了列表里的一个账号:在它下面展开编辑表单(回显名称和令牌),并重新检查权限。
    fn pick_account(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let token = KeyringSecretStore
            .get(&AppSettings::token_key(name))
            .ok()
            .flatten()
            .unwrap_or_default();
        self.account_edit = Editing::Existing(name.to_owned());
        self.form_status = Status::default();
        self.account_name
            .update(cx, |state, cx| state.set_value(name.to_owned(), window, cx));
        self.account_token
            .update(cx, |state, cx| state.set_value(token, window, cx));
        self.recheck_account(name, window, cx);
    }
    fn recheck_account(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match KeyringSecretStore.get(&AppSettings::token_key(name)) {
            Ok(Some(token)) => {
                self.run_permission_check(name.to_owned(), token, Saving::CheckOnly, window, cx)
            }
            Ok(None) => {
                self.account_status = Status::failed("令牌没有保存，请重新粘贴");
                cx.notify();
            }
            Err(error) => {
                self.account_status = Status::failed(&error.to_string());
                cx.notify();
            }
        }
    }

    fn run_permission_check(
        &mut self,
        name: String,
        token: String,
        saving: Saving,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let busy = Status::busy(&format!("正在检查「{name}」…"));
        *self.status_for(saving) = busy;
        self.shown = Some(name.clone());
        cx.notify();
        let check_token = token.clone();
        let task = cx.background_spawn(async move {
            let client = CloudflareClient::new(&check_token);
            let zones = client.zones()?;
            let permissions = zones
                .first()
                .map(|zone| client.check_permissions(zone))
                .unwrap_or_default();
            Ok::<_, CloudflareError>((zones, permissions))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let status = match result {
                    Ok((zones, _)) if zones.is_empty() => {
                        Status::failed("令牌看不到任何域名，检查「区域资源」")
                    }
                    Ok((zones, permissions)) => {
                        let names: Vec<String> =
                            zones.iter().map(|zone| zone.name.clone()).collect();
                        let usage = Usage::of(&permissions);
                        view.permissions.insert(name.clone(), permissions);
                        let seen = format!("可管理：{}", names.join("、"));
                        if !usage.web {
                            let tail = if saving == Saving::Store {
                                "，没有保存"
                            } else {
                                ""
                            };
                            Status::failed(&format!("{seen}。缺 {} 项权限{tail}", usage.missing))
                        } else if saving == Saving::Store {
                            view.save_account(&name, &token, &seen, window, cx)
                        } else if usage.missing > 0 {
                            Status::done(&format!(
                                "{seen}。缺 {} 项权限（只影响视频）",
                                usage.missing
                            ))
                        } else {
                            Status::done(&format!("{seen}。权限齐全"))
                        }
                    }
                    Err(error) if error.is_rejected() => {
                        Status::failed(&format!("令牌不对或已失效，请重新复制粘贴（{error}）"))
                    }
                    Err(error) => {
                        Status::failed(&format!("连不上 Cloudflare，稍后再试（{error}）"))
                    }
                };
                *view.status_for(saving) = status;
                cx.notify();
            });
        })
        .detach();
    }

    fn status_for(&mut self, saving: Saving) -> &mut Status {
        match saving {
            Saving::Store => &mut self.form_status,
            Saving::CheckOnly => &mut self.account_status,
        }
    }

    fn save_account(
        &mut self,
        name: &str,
        token: &str,
        seen: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Status {
        let original = match &self.account_edit {
            Editing::Existing(original) => Some(original.clone()),
            Editing::New | Editing::Closed => None,
        };
        if let Err(error) = KeyringSecretStore.set(&AppSettings::token_key(name), token) {
            return Status::failed(&error.to_string());
        }
        match original.as_deref() {
            Some(original) if original != name => {
                let _ = KeyringSecretStore.delete(&AppSettings::token_key(original));
                for account in &mut self.settings.accounts {
                    if account == original {
                        name.clone_into(account);
                    }
                }
                if self.settings.current_account.as_deref() == Some(original) {
                    self.settings.current_account = Some(name.to_owned());
                }
                if let Some(found) = self.permissions.remove(original) {
                    self.permissions.insert(name.to_owned(), found);
                }
                self.shown = Some(name.to_owned());
            }
            Some(_) => {}
            None => {
                self.settings.accounts.push(name.to_owned());
                self.settings.current_account = Some(name.to_owned());
            }
        }
        match self.save(SettingsChanged::Accounts, cx) {
            Ok(()) => {
                self.account_edit = Editing::Closed;
                self.account_status = Status::done(&format!("已保存「{name}」。{seen}"));
                Status::default()
            }
            Err(error) => Status::failed(&error),
        }
    }
    fn use_account(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.current_account = Some(name.to_owned());
        if let Err(error) = self.save(SettingsChanged::Accounts, cx) {
            window.push_notification(Notification::error(error), cx);
        }
        cx.notify();
    }

    fn confirm_delete_account(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let name = name.to_owned();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let target = name.clone();
            alert
                .title(format!("删除账号「{name}」？"))
                .description("只删本机保存的令牌。")
                .confirm()
                .ok_text("删除")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |view, cx| view.delete_account(&target, window, cx));
                    true
                })
        });
    }

    fn delete_account(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let _ = KeyringSecretStore.delete(&AppSettings::token_key(name));
        self.settings.accounts.retain(|account| account != name);
        if self.account_edit == Editing::Existing(name.to_owned()) {
            self.account_edit = Editing::Closed;
        }
        self.permissions.remove(name);
        if self.shown.as_deref() == Some(name) {
            self.shown = None;
        }
        if self.settings.current_account.as_deref() == Some(name) {
            self.settings.current_account = self.settings.accounts.first().cloned();
        }
        if let Err(error) = self.save(SettingsChanged::Accounts, cx) {
            window.push_notification(Notification::error(error), cx);
        }
        self.account_status = Status::done(&format!("已删除「{name}」"));
        cx.notify();
    }

    // ------------------------------------------------------------ 优选域名

    fn check_preferred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.preferred, cx);
        let host: Result<HostName, _> = text.parse();
        let Ok(host) = host else {
            self.preferred_status = Status::failed("不像域名");
            return cx.notify();
        };
        self.preferred_status = Status::busy("查询中…");
        cx.notify();
        let domain = host.as_str().to_owned();
        let lookup_domain = domain.clone();
        let task =
            cx.background_spawn(
                async move { preferred_addresses(&DohNetwork::new(), &lookup_domain) },
            );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, _, cx| {
                view.preferred_status = match result {
                    Ok(addresses) => {
                        view.settings.preferred = domain;
                        let found: Vec<String> = addresses
                            .iter()
                            .map(|address| format!("{} {}", address.carrier, address.address))
                            .collect();
                        match view.save(SettingsChanged::Preferred, cx) {
                            Ok(()) => Status::done(&format!("已保存：{}", found.join(",  "))),
                            Err(error) => Status::failed(&error),
                        }
                    }
                    Err(error) => Status::failed(&error.0),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ 服务器

    fn read_server_form(
        &self,
        cx: &Context<Self>,
    ) -> Result<(ServerEntry, Vec<ServerSecret>), String> {
        let name = Self::text(&self.server_name, cx);
        if name.is_empty() {
            return Err("名称必填".to_owned());
        }
        let original = match &self.server_edit {
            Editing::Existing(original) => Some(original.as_str()),
            Editing::New | Editing::Closed => None,
        };
        if original != Some(name.as_str())
            && self
                .settings
                .servers
                .iter()
                .any(|server| server.name == name)
        {
            return Err("已有同名服务器".to_owned());
        }
        let panel = if Self::selected(&self.server_panel, cx) == 0 {
            PanelKind::Bt
        } else {
            PanelKind::OnePanel
        };
        let mut secrets = Vec::new();
        let (connection, address) = if Self::selected(&self.server_via, cx) == 1 {
            let host = Self::text(&self.ssh_host, cx);
            let port: u16 = Self::text(&self.ssh_port, cx)
                .parse()
                .map_err(|_| "SSH 端口要填 1~65535 的数字".to_owned())?;
            let user = Self::text(&self.ssh_user, cx);
            if host.is_empty() || user.is_empty() {
                return Err("服务器 IP 和用户都要填".to_owned());
            }
            let login = if Self::selected(&self.ssh_login, cx) == 0 {
                SshLogin::Password
            } else {
                SshLogin::Key
            };
            match login {
                SshLogin::Password => {
                    let password = Self::text(&self.ssh_password, cx);
                    if password.is_empty() {
                        return Err("要填 SSH 密码".to_owned());
                    }
                    secrets.push(ServerSecret {
                        part: "password",
                        value: password,
                    });
                }
                SshLogin::Key => {
                    let typed = self.ssh_key.read(cx).value().trim().to_owned();
                    let key = if typed.is_empty() && self.stored_key {
                        original
                            .and_then(|original| {
                                self.settings
                                    .servers
                                    .iter()
                                    .find(|server| server.name == original)
                            })
                            .and_then(|server| {
                                KeyringSecretStore
                                    .get(&server.secret_key("key"))
                                    .ok()
                                    .flatten()
                            })
                            .unwrap_or_default()
                    } else {
                        typed
                    };
                    if !key.contains("PRIVATE KEY") {
                        return Err("私钥要整段粘贴，包括 -----BEGIN 和 -----END 那两行".to_owned());
                    }
                    secrets.push(ServerSecret {
                        part: "key",
                        value: key,
                    });
                    let passphrase = Self::text(&self.ssh_passphrase, cx);
                    if !passphrase.is_empty() {
                        secrets.push(ServerSecret {
                            part: "passphrase",
                            value: passphrase,
                        });
                    }
                }
            }
            (
                ServerConnection::Ssh {
                    host: host.clone(),
                    port,
                    user,
                    login,
                },
                host,
            )
        } else {
            let url = Self::text(&self.panel_url, cx);
            let key = Self::text(&self.panel_key, cx);
            if !url.contains("://") || key.is_empty() {
                return Err("面板地址要以 http:// 或 https:// 开头，API 密钥也要填".to_owned());
            }
            let host = url
                .split("://")
                .nth(1)
                .unwrap_or_default()
                .split(['/', ':'])
                .next()
                .unwrap_or_default()
                .to_owned();
            secrets.push(ServerSecret {
                part: "api",
                value: key,
            });
            (ServerConnection::Api { url }, host)
        };
        Ok((
            ServerEntry {
                name,
                panel,
                connection,
                addresses: vec![address],
            },
            secrets,
        ))
    }

    fn test_server(&mut self, trust: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (server, secrets) = match self.read_server_form(cx) {
            Ok(form) => form,
            Err(error) => {
                self.server_status = Status::failed(&error);
                return cx.notify();
            }
        };
        self.server_status = Status::busy("连接中…");
        cx.notify();
        let known_hosts: PathBuf = known_hosts_file(self.store.folder());
        let test_server = server.clone();
        let test_secrets = secrets.clone();
        let task = cx.background_spawn(async move {
            let memory = InMemorySecretStore::default();
            for secret in &test_secrets {
                let _ = memory.set(&test_server.secret_key(secret.part), &secret.value);
            }
            let panel = open_panel(&test_server, &memory, &known_hosts, trust.as_deref())?;
            panel
                .sites()
                .map(|sites| sites.len())
                .map_err(|error| SshError::Failed(error.0))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                match result {
                    Ok(count) => view.save_server(server, &secrets, count, window, cx),
                    Err(SshError::UnknownHost { fingerprint }) => {
                        view.server_status = Status::busy("待确认指纹");
                        let settings = cx.entity().downgrade();
                        let question = fingerprint.clone();
                        window.open_alert_dialog(cx, move |alert, _, _| {
                            let settings = settings.clone();
                            let rejected = settings.clone();
                            let fingerprint = fingerprint.clone();
                            alert
                                .title("确认服务器指纹")
                                .description(question.clone())
                                .confirm()
                                .ok_text("确认")
                                .cancel_text("取消")
                                .on_ok(move |_, window, cx| {
                                    let fingerprint = fingerprint.clone();
                                    let _ = settings.update(cx, |view, cx| {
                                        view.test_server(Some(fingerprint), window, cx)
                                    });
                                    true
                                })
                                .on_cancel(move |_, _, cx| {
                                    let _ = rejected.update(cx, |view, cx| {
                                        view.server_status = Status::failed("未确认指纹，未保存");
                                        cx.notify();
                                    });
                                    true
                                })
                        });
                    }
                    Err(SshError::Failed(reason)) => view.server_status = Status::failed(&reason),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_server(
        &mut self,
        server: ServerEntry,
        secrets: &[ServerSecret],
        count: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = match &self.server_edit {
            Editing::Existing(original) => Some(original.clone()),
            Editing::New | Editing::Closed => None,
        };
        // 编辑时先清掉旧的密钥:换了登录方式或改了名字,旧的就没用了
        if let Some(old) = original.as_ref().and_then(|original| {
            self.settings
                .servers
                .iter()
                .find(|found| &found.name == original)
        }) {
            for part in ["password", "key", "passphrase", "api"] {
                let _ = KeyringSecretStore.delete(&old.secret_key(part));
            }
        }
        for secret in secrets {
            if let Err(error) =
                KeyringSecretStore.set(&server.secret_key(secret.part), &secret.value)
            {
                self.server_status = Status::failed(&error.to_string());
                return;
            }
        }
        let name = server.name.clone();
        let position = original.as_ref().and_then(|original| {
            self.settings
                .servers
                .iter()
                .position(|found| &found.name == original)
        });
        match position {
            Some(index) => self.settings.servers[index] = server,
            None => self.settings.servers.push(server),
        }
        self.server_status = match self.save(SettingsChanged::Servers, cx) {
            Ok(()) => {
                self.server_edit = Editing::Closed;
                Status::done(&format!("已保存「{name}」，{count} 个网站"))
            }
            Err(error) => Status::failed(&error),
        };
    }

    fn open_new_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.server_edit = Editing::New;
        self.stored_key = false;
        self.server_status = Status::default();
        for state in [
            &self.server_name,
            &self.ssh_host,
            &self.ssh_password,
            &self.ssh_passphrase,
            &self.panel_url,
            &self.panel_key,
        ] {
            state.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.ssh_port
            .update(cx, |state, cx| state.set_value("22", window, cx));
        self.ssh_user
            .update(cx, |state, cx| state.set_value("root", window, cx));
        self.ssh_key
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// 点了一台服务器:在它下面展开编辑表单,回显所有设置和密钥。
    fn pick_server(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self
            .settings
            .servers
            .iter()
            .find(|server| server.name == name)
            .cloned()
        else {
            return;
        };
        self.open_new_server(window, cx);
        self.server_edit = Editing::Existing(name.to_owned());
        let secret = |part: &str| {
            KeyringSecretStore
                .get(&server.secret_key(part))
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let set = |state: &Entity<InputState>,
                   value: String,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            state.update(cx, |state, cx| state.set_value(value, window, cx));
        };
        let choose = |state: &Entity<SelectState<Vec<SharedString>>>,
                      row: usize,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
            state.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::default().row(row)), window, cx)
            });
        };
        set(&self.server_name, server.name.clone(), window, cx);
        choose(
            &self.server_panel,
            usize::from(server.panel == PanelKind::OnePanel),
            window,
            cx,
        );
        match &server.connection {
            ServerConnection::Ssh {
                host,
                port,
                user,
                login,
            } => {
                choose(&self.server_via, 1, window, cx);
                set(&self.ssh_host, host.clone(), window, cx);
                set(&self.ssh_port, port.to_string(), window, cx);
                set(&self.ssh_user, user.clone(), window, cx);
                choose(
                    &self.ssh_login,
                    usize::from(*login == SshLogin::Key),
                    window,
                    cx,
                );
                set(&self.ssh_password, secret("password"), window, cx);
                set(&self.ssh_passphrase, secret("passphrase"), window, cx);
                // 私钥是多行明文，不回显；留空保存时沿用已保存的
                self.stored_key = !secret("key").is_empty();
            }
            ServerConnection::Api { url } => {
                choose(&self.server_via, 0, window, cx);
                set(&self.panel_url, url.clone(), window, cx);
                set(&self.panel_key, secret("api"), window, cx);
            }
        }
        cx.notify();
    }

    fn close_server_form(&mut self, cx: &mut Context<Self>) {
        self.server_edit = Editing::Closed;
        self.server_status = Status::default();
        cx.notify();
    }
    fn delete_server(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(server) = self
            .settings
            .servers
            .iter()
            .find(|server| server.name == name)
        {
            for part in ["password", "key", "passphrase", "api"] {
                let _ = KeyringSecretStore.delete(&server.secret_key(part));
            }
        }
        self.settings.servers.retain(|server| server.name != name);
        if self.server_edit == Editing::Existing(name.to_owned()) {
            self.server_edit = Editing::Closed;
        }
        if let Err(error) = self.save(SettingsChanged::Servers, cx) {
            window.push_notification(Notification::error(error), cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------ 画面

    fn status_line(status: &Status, cx: &Context<Self>) -> AnyElement {
        if status.text.is_empty() {
            return div().into_any_element();
        }
        let color = if status.failed {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        div()
            .text_sm()
            .text_color(color)
            .child(status.text.clone())
            .into_any_element()
    }

    fn section(title: &str, cx: &Context<Self>) -> gpui_kit::Div {
        v_flex()
            .gap_3()
            .p_4()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            )
    }

    fn field(label: &str, child: impl IntoElement) -> gpui_kit::Div {
        v_flex()
            .gap_1()
            .child(div().text_sm().child(label.to_owned()))
            .child(child)
    }

    fn note(text: &str, cx: &Context<Self>) -> AnyElement {
        div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text.to_owned())
            .into_any_element()
    }

    /// 权限表:添加账号时看要哪些;给了检查结果就多一列「结果」。两处同一个样子。
    fn permission_table(
        results: Option<&[TokenPermission]>,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (success, danger, muted) = (
            cx.theme().success,
            cx.theme().danger,
            cx.theme().muted_foreground,
        );
        let mut header = TableRow::new()
            .child(TableHead::new().child("策略"))
            .child(TableHead::new().child("分组"))
            .child(TableHead::new().child("权限"))
            .child(TableHead::new().child("级别"))
            .child(TableHead::new().child("用途"));
        if results.is_some() {
            header = header.child(TableHead::new().child("结果"));
        }
        let rows = TOKEN_PERMISSIONS.iter().map(|spec| {
            let row = TableRow::new()
                .child(TableCell::new().child(spec.policy))
                .child(TableCell::new().child(spec.group))
                .child(TableCell::new().child(spec.name))
                .child(TableCell::new().child(spec.level))
                .child(TableCell::new().child(spec.usage));
            let Some(results) = results else {
                return row;
            };
            let grant = results
                .iter()
                .find(|permission| permission.name == spec.name)
                .map(|permission| permission.grant);
            let (text, color) = match grant {
                Some(Grant::Yes) => ("✓ 有", success),
                Some(Grant::No) => ("✗ 没有", danger),
                Some(Grant::Unknown) | None => ("? 查不了", muted),
            };
            row.child(TableCell::new().child(div().text_color(color).child(text)))
        });
        div()
            .id(id)
            .child(
                Table::new()
                    .small()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(TableHeader::new().child(header))
                    .child(TableBody::new().children(rows)),
            )
            .into_any_element()
    }

    /// 刚检查过的那个账号的权限。
    fn result_table(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = self.shown.as_ref()?;
        let permissions = self.permissions.get(name)?.clone();
        Some(Self::permission_table(
            Some(&permissions),
            "permission-results",
            cx,
        ))
    }

    fn token_steps(cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .children(TOKEN_STEPS.iter().enumerate().map(|(index, step)| {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(format!("{}. {step}", index + 1))
            }))
            .into_any_element()
    }

    /// 账号列表里的一行:名字、权限概况、是否在用;点整行检查权限。
    fn account_row(&self, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = self.settings.current_account.as_deref() == Some(name);
        let shown = self.account_edit == Editing::Existing(name.to_owned());
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let usage = self.permissions.get(name).map(|found| Usage::of(found));
        let (border, background) = (
            if shown { theme.primary } else { theme.border },
            theme.background,
        );
        let picked = name.to_owned();
        let switch = name.to_owned();
        let delete = name.to_owned();
        h_flex()
            .gap_3()
            .px_3()
            .border_1()
            .border_color(border)
            .rounded(theme.radius)
            .bg(background)
            .child(
                v_flex()
                    .id(SharedString::from(format!("account-{name}")))
                    .flex_1()
                    .py_2()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_account(&picked, window, cx)
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(name.to_owned())
                            .when(current, |this| {
                                this.child(Tag::primary().small().child("正在使用"))
                            }),
                    )
                    .child(match usage {
                        None => div()
                            .text_sm()
                            .text_color(muted)
                            .child("未检查")
                            .into_any_element(),
                        Some(usage) => h_flex()
                            .gap_2()
                            .child(usage_tag("网页", usage.web))
                            .child(usage_tag("视频", usage.media))
                            .when(usage.missing > 0, |this| {
                                this.child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(format!("缺 {} 项权限", usage.missing)),
                                )
                            })
                            .into_any_element(),
                    }),
            )
            .when(!current, |this| {
                this.child(
                    Button::new(SharedString::from(format!("use-account-{name}")))
                        .label("切换到它")
                        .small()
                        .outline()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.use_account(&switch, window, cx);
                        })),
                )
            })
            .child(
                Button::new(SharedString::from(format!("delete-account-{name}")))
                    .label("删除")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_delete_account(&delete, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// 账号表单:新建时带上创建令牌的步骤和权限表。
    fn account_form(&self, is_new: bool, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.account_status.busy || self.form_status.busy;
        let can_cancel = !self.settings.accounts.is_empty();
        let guide = is_new.then(|| {
            v_flex()
                .gap_3()
                .child(Self::token_steps(cx))
                .child(
                    h_flex().child(
                        Button::new("open-token-page")
                            .label("打开 Cloudflare 令牌页面")
                            .small()
                            .outline()
                            .on_click(|_, _, cx| cx.open_url(TOKEN_PAGE)),
                    ),
                )
                .child(Self::permission_table(None, "permission-requirements", cx))
                .child(Self::note(SAAS_NOTE, cx))
        });
        v_flex()
            .gap_3()
            .p_3()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted)
            .when_some(guide, |this, guide| this.child(guide))
            .child(Self::field("名称", Input::new(&self.account_name)))
            .child(Self::field(
                "API 令牌",
                Input::new(&self.account_token).mask_toggle(),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-account")
                            .primary()
                            .label("检查并保存")
                            .loading(self.form_status.busy)
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.check_account(window, cx)),
                            ),
                    )
                    .when(can_cancel, |this| {
                        this.child(
                            Button::new("cancel-account")
                                .label("取消")
                                .ghost()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.close_account_form(cx)),
                                ),
                        )
                    }),
            )
            .child(Self::status_line(&self.form_status, cx))
            .into_any_element()
    }

    fn accounts_section(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let editing = self.account_edit.clone();
        let mut list = v_flex().gap_2();
        for name in self.settings.accounts.clone() {
            list = list.child(self.account_row(&name, cx));
            if editing == Editing::Existing(name.clone()) {
                list = list.child(self.account_form(false, cx));
            }
        }
        let has_accounts = !self.settings.accounts.is_empty();
        let results = self.result_table(cx);
        let adding = editing == Editing::New || !has_accounts;
        Self::section("Cloudflare 账号", cx)
            .when(has_accounts, |this| {
                this.child(list)
                    .child(Self::status_line(&self.account_status, cx))
                    .when_some(results, |this, table| this.child(table))
            })
            .child(if adding {
                self.account_form(true, cx)
            } else {
                h_flex()
                    .child(
                        Button::new("add-account")
                            .label("＋ 添加账号")
                            .outline()
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.open_new_account(window, cx)
                                }),
                            ),
                    )
                    .into_any_element()
            })
    }
    fn preferred_section(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        Self::section("优选域名", cx)
            .child(
                h_flex()
                    .gap_3()
                    .child(div().w(px(320.)).child(Input::new(&self.preferred)))
                    .child(
                        Button::new("save-preferred")
                            .primary()
                            .label("检查并保存")
                            .loading(self.preferred_status.busy)
                            .disabled(self.preferred_status.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.check_preferred(window, cx)),
                            ),
                    ),
            )
            .child(Self::status_line(&self.preferred_status, cx))
    }

    fn server_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let by_ssh = Self::selected(&self.server_via, cx) == 1;
        let by_key = Self::selected(&self.ssh_login, cx) == 1;
        let is_bt = Self::selected(&self.server_panel, cx) == 0;
        let busy = self.server_status.busy;
        let can_cancel = !self.settings.servers.is_empty();
        let mut form = v_flex()
            .gap_3()
            .p_3()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted)
            .child(Self::field("名称", Input::new(&self.server_name)))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(200.))
                            .child(Self::field("面板", Select::new(&self.server_panel))),
                    )
                    .child(
                        div()
                            .w(px(240.))
                            .child(Self::field("连接方式", Select::new(&self.server_via))),
                    ),
            );
        if by_ssh {
            form = form.child(Self::note(SSH_NOTE, cx)).child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(240.))
                            .child(Self::field("服务器 IP", Input::new(&self.ssh_host))),
                    )
                    .child(
                        div()
                            .w(px(100.))
                            .child(Self::field("SSH 端口", Input::new(&self.ssh_port))),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .child(Self::field("用户", Input::new(&self.ssh_user))),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .child(Self::field("登录方式", Select::new(&self.ssh_login))),
                    ),
            );
            form = if by_key {
                form.child(Self::field(
                    if self.stored_key {
                        "私钥（已保存，留空不改）"
                    } else {
                        "私钥"
                    },
                    Textarea::new(&self.ssh_key),
                ))
                .child(Self::field(
                    "私钥密码",
                    Input::new(&self.ssh_passphrase).mask_toggle(),
                ))
            } else {
                form.child(Self::field(
                    "SSH 密码",
                    Input::new(&self.ssh_password).mask_toggle(),
                ))
            };
        } else {
            form = form
                .child(self.panel_api_steps(is_bt, cx))
                .child(Self::field(PANEL_URL_HINT, Input::new(&self.panel_url)))
                .child(Self::field(
                    "API 密钥",
                    Input::new(&self.panel_key).mask_toggle(),
                ));
        }
        form.child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("save-server")
                        .primary()
                        .label("测试并保存")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.test_server(None, window, cx)),
                        ),
                )
                .when(can_cancel, |this| {
                    this.child(
                        Button::new("cancel-server")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.close_server_form(cx))),
                    )
                }),
        )
        .child(Self::status_line(&self.server_status, cx))
        .into_any_element()
    }

    /// 在面板里开启 API 的步骤,最后一步带本机公网 IP 和复制按钮。
    fn panel_api_steps(&self, is_bt: bool, cx: &mut Context<Self>) -> AnyElement {
        let steps = if is_bt {
            BT_API_STEPS
        } else {
            ONE_PANEL_API_STEPS
        };
        let muted = cx.theme().muted_foreground;
        let ip = self.public_ip.clone();
        v_flex()
            .gap_1()
            .children(steps.iter().enumerate().map(|(index, step)| {
                let line = h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(format!("{}. {step}", index + 1));
                if index != IP_STEP {
                    return line;
                }
                match &ip {
                    Some(ip) => {
                        let copied = ip.clone();
                        line.child(div().text_color(cx.theme().foreground).child(ip.clone()))
                            .child(
                                Button::new("copy-ip")
                                    .label("复制")
                                    .xsmall()
                                    .outline()
                                    .on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copied.clone(),
                                        ));
                                        window
                                            .push_notification(Notification::success("已复制"), cx);
                                    }),
                            )
                    }
                    None => line.child("查询中…"),
                }
            }))
            .into_any_element()
    }

    fn server_row(&self, server: &ServerEntry, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.server_edit == Editing::Existing(server.name.clone());
        let via = match &server.connection {
            ServerConnection::Ssh { host, .. } => format!("SSH {host}"),
            ServerConnection::Api { url } => format!("面板地址 {url}"),
        };
        let picked = server.name.clone();
        let target = server.name.clone();
        let border = if editing {
            cx.theme().primary
        } else {
            cx.theme().border
        };
        h_flex()
            .gap_3()
            .px_3()
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius)
            .child(
                v_flex()
                    .id(SharedString::from(format!("server-{}", server.name)))
                    .flex_1()
                    .py_2()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.pick_server(&picked, window, cx)
                        }),
                    )
                    .child(server.name.clone())
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{} · {via}", server.panel.label())),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("delete-server-{}", server.name)))
                    .label("删除")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.delete_server(&target, window, cx)
                    })),
            )
            .into_any_element()
    }

    fn servers_section(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut list = v_flex().gap_2();
        for server in &self.settings.servers {
            list = list.child(self.server_row(server, cx));
            if self.server_edit == Editing::Existing(server.name.clone()) {
                list = list.child(self.server_form(cx));
            }
        }
        let has_servers = !self.settings.servers.is_empty();
        let adding = self.server_edit == Editing::New || !has_servers;
        let editing_existing = matches!(self.server_edit, Editing::Existing(_));
        Self::section("服务器", cx)
            .when(has_servers, |this| this.child(list))
            .when(!adding && !editing_existing, |this| {
                this.child(Self::status_line(&self.server_status, cx))
            })
            .child(if adding {
                self.server_form(cx)
            } else {
                h_flex()
                    .child(
                        Button::new("add-server")
                            .label("＋ 添加服务器")
                            .outline()
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_new_server(window, cx)),
                            ),
                    )
                    .into_any_element()
            })
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_4()
                    .p_4()
                    .max_w(px(900.))
                    .child(self.accounts_section(cx))
                    .child(self.preferred_section(cx))
                    .child(self.servers_section(cx)),
            )
    }
}
