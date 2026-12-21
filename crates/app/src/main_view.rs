use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, mem};

use async_channel::Sender;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, WeakEntity, Window, div, px,
};
use yx_adapters::{
    AppSettings, CloudflareClient, FileStateStore, GithubUpdates, KeyringSecretStore,
};
use yx_core::{
    AddRequest, CloudflareApi as _, HostKind, HostName, HostOutcome, Line, MediaUrl, PanelChoice,
    ProxyAddress, RecordType, Release, SecretStore as _, SiteChoice, StateStore as _,
};

use crate::gui_ui::{UiEvent, WaitProgress};
use crate::help_text::SWITCH_NOTE;
use crate::host_row::HostRow;
use crate::job::{self, Job, JobSetup};
use crate::settings_view::{SettingsChanged, SettingsView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Domains,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogKind {
    Section,
    Ok,
    Warn,
    Fail,
}

#[derive(Clone, Debug)]
struct LogLine {
    kind: LogKind,
    text: String,
}

/// 正在后台做的事。
struct RunningJob {
    label: &'static str,
    cancel: Arc<AtomicBool>,
}

/// 主窗口:顶栏、域名表、操作按钮、进度日志;设置页也在这里切换。
pub struct MainView {
    store: FileStateStore,
    settings: AppSettings,
    page: Page,
    account: Entity<SelectState<Vec<SharedString>>>,
    settings_view: Entity<SettingsView>,
    rows: Vec<HostRow>,
    selected: BTreeSet<String>,
    /// 类型筛选:0 全部、1 网页、2 视频。
    kind_filter: usize,
    /// 线路筛选:0 全部、1 优选、2 普通。
    line_filter: usize,
    /// 根域名筛选;`None` 是全部。
    zone_filter: Option<String>,
    zone_select: Entity<SelectState<Vec<SharedString>>>,
    log: Vec<LogLine>,
    log_scroll: ScrollHandle,
    waiting: Option<WaitProgress>,
    running: Option<RunningJob>,
    /// 做完手上的事后要重读域名列表(期间换了账号)。
    refresh_after: bool,
    events: Sender<UiEvent>,
    add_form: Entity<AddDomainsForm>,
    /// 正在表格里就地编辑配置的域名。
    editing: Option<String>,
    edit_source: Entity<InputState>,
    edit_origin: Entity<InputState>,
    edit_panel: Entity<SelectState<Vec<SharedString>>>,
    edit_bucket: Entity<SelectState<Vec<SharedString>>>,
    /// 桶列表还在读、或读失败时的说明。
    bucket_note: Option<String>,
    _bucket_task: Option<Task<()>>,
    edit_site: Entity<InputState>,
    edit_proxy: Entity<InputState>,
    edit_url: Entity<InputState>,
    edit_error: Option<String>,
    /// 启动时查到的新版本。
    update: Option<Release>,
    /// 正在下载、安装新版本。
    updating: bool,
    _update_task: Option<Task<()>>,
    _receiver: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl MainView {
    pub fn new(store: FileStateStore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = store.load_settings().unwrap_or_default();
        let account = cx.new(|cx| {
            SelectState::new(
                account_items(&settings),
                current_index(&settings),
                window,
                cx,
            )
        });
        let settings_view = cx.new(|cx| SettingsView::new(store.clone(), window, cx));
        let add_form = cx.new(|cx| AddDomainsForm::new(window, cx));
        let zone_select = cx.new(|cx| {
            SelectState::new(
                vec![SharedString::from("全部根域名")],
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let (events, receiver) = async_channel::unbounded();
        let receiver_task = cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        view.handle(event, window, cx);
                        // 滚到底是在下一次布局时才生效的,再画一帧让滚动条跟上
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &settings_view,
                window,
                |this, _, change: &SettingsChanged, window, cx| {
                    this.reload_settings(*change, window, cx);
                },
            ),
            cx.subscribe_in(
                &account,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    let SelectEvent::Confirm(Some(name)) = event else {
                        return;
                    };
                    if this.settings.current_account.as_deref() == Some(name.as_ref()) {
                        return;
                    }
                    this.settings.current_account = Some(name.to_string());
                    if let Err(error) = this.store.save_settings(&this.settings) {
                        window.push_notification(Notification::error(error.to_string()), cx);
                    }
                    this.rows.clear();
                    this.selected.clear();
                    this.start(Job::Refresh, window, cx);
                },
            ),
            cx.subscribe_in(
                &zone_select,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, _, cx| {
                    let SelectEvent::Confirm(choice) = event;
                    this.zone_filter = choice
                        .as_ref()
                        .map(ToString::to_string)
                        .filter(|zone| zone != "全部根域名");
                    cx.notify();
                },
            ),
        ];
        let mut view = Self {
            store,
            settings,
            page: Page::Domains,
            account,
            settings_view,
            rows: Vec::new(),
            selected: BTreeSet::new(),
            kind_filter: 0,
            line_filter: 0,
            zone_filter: None,
            zone_select,
            log: Vec::new(),
            log_scroll: ScrollHandle::new(),
            waiting: None,
            running: None,
            refresh_after: false,
            events,
            add_form,
            editing: None,
            edit_source: cx
                .new(|cx| InputState::new(window, cx).placeholder("IP 或域名，多个用逗号隔开")),
            edit_origin: cx.new(|cx| InputState::new(window, cx)),
            edit_panel: cx.new(|cx| SelectState::new(Vec::<SharedString>::new(), None, window, cx)),
            edit_proxy: cx.new(|cx| {
                InputState::new(window, cx).placeholder("如 127.0.0.1:3000；空 = 静态网站")
            }),
            edit_bucket: cx
                .new(|cx| SelectState::new(Vec::<SharedString>::new(), None, window, cx)),
            bucket_note: None,
            _bucket_task: None,
            edit_site: cx
                .new(|cx| InputState::new(window, cx).placeholder("网站名称；填「新建」则新建")),
            edit_url: cx.new(|cx| InputState::new(window, cx).placeholder("https://…")),
            edit_error: None,
            update: None,
            updating: false,
            _update_task: None,
            _receiver: receiver_task,
            _subscriptions: subscriptions,
        };
        // 改了输入就把上次保存的报错去掉,免得看着像还没改好
        for input in [
            view.edit_source.clone(),
            view.edit_origin.clone(),
            view.edit_site.clone(),
            view.edit_proxy.clone(),
            view.edit_url.clone(),
        ] {
            view._subscriptions
                .push(cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) && this.edit_error.take().is_some() {
                        cx.notify();
                    }
                }));
        }
        if view.is_configured() {
            view.start(Job::Refresh, window, cx);
        } else {
            view.page = Page::Settings;
        }
        view.check_update(window, cx);
        view
    }

    fn is_configured(&self) -> bool {
        self.settings.current_account.is_some() && !self.settings.preferred.is_empty()
    }

    fn reload_settings(
        &mut self,
        change: SettingsChanged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings = self.store.load_settings().unwrap_or_default();
        let items = account_items(&self.settings);
        let index = current_index(&self.settings);
        self.account.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_index(index, window, cx);
        });
        if change != SettingsChanged::Servers {
            self.switch_lists(window, cx);
        }
        cx.notify();
    }

    /// 账号或优选域名换了:清掉旧的列表,重新读。正在做事时等它做完再读。
    fn switch_lists(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        self.selected.clear();
        if !self.is_configured() {
            return;
        }
        if self.running.is_some() {
            self.refresh_after = true;
            return;
        }
        self.start(Job::Refresh, window, cx);
    }

    // ------------------------------------------------------------ 后台任务

    fn start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            window.push_notification(Notification::warning("有任务进行中"), cx);
            return;
        }
        let Some(account) = self.settings.current_account.clone() else {
            window.push_notification(Notification::warning("请先添加 Cloudflare 账号"), cx);
            return;
        };
        if self.settings.preferred.is_empty() {
            window.push_notification(Notification::warning("请先设置优选域名"), cx);
            return;
        }
        let token = match KeyringSecretStore.get(&AppSettings::token_key(&account)) {
            Ok(Some(token)) => token,
            Ok(None) => {
                window
                    .push_notification(Notification::error(format!("「{account}」未保存令牌")), cx);
                return;
            }
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        let setup = JobSetup {
            token,
            preferred: self.settings.preferred.clone(),
            servers: self.settings.servers.clone(),
            folder: self.store.folder().to_path_buf(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.push_log(LogKind::Section, &format!("—— {} ——", job.label()));
        self.running = Some(RunningJob {
            label: job.label(),
            cancel: Arc::clone(&cancel),
        });
        job::start(job, setup, self.events.clone(), cancel);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Relaxed);
            self.push_log(LogKind::Warn, "正在取消，重新运行可继续");
            cx.notify();
        }
    }

    fn push_log(&mut self, kind: LogKind, text: &str) {
        self.log.push(LogLine {
            kind,
            text: text.to_owned(),
        });
        if self.log.len() > 2000 {
            self.log.drain(..500);
        }
        self.log_scroll.scroll_to_bottom();
    }

    fn handle(&mut self, event: UiEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            UiEvent::Section(title) => self.push_log(LogKind::Section, &title),
            UiEvent::Ok(text) => self.push_log(LogKind::Ok, &text),
            UiEvent::Warn(text) => self.push_log(LogKind::Warn, &text),
            UiEvent::Fail(text) => self.push_log(LogKind::Fail, &text),
            UiEvent::Waiting(progress) => self.waiting = progress,
            UiEvent::Confirm { question, reply } => open_confirm(&question, reply, window, cx),
            UiEvent::Choose {
                title,
                options,
                reply,
            } => open_choice(&title, options, reply, window, cx),
            UiEvent::AskText { title, reply } => open_text(&title, reply, window, cx),
            UiEvent::Hosts(known) => {
                let mut rows: Vec<HostRow> = known.iter().map(HostRow::from_known).collect();
                for row in &mut rows {
                    if let Some(old) = self.rows.iter().find(|old| old.host == row.host) {
                        row.line = old.line;
                        row.certificate.clone_from(&old.certificate);
                        row.now.clone_from(&old.now);
                        row.carriers.clone_from(&old.carriers);
                        row.result.clone_from(&old.result);
                    }
                }
                self.selected
                    .retain(|host| rows.iter().any(|row| &row.host == host));
                self.rows = rows;
                self.refresh_zone_choices(window, cx);
            }
            UiEvent::Report(report) => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.host == report.host) {
                    row.apply(&report);
                }
            }
            UiEvent::Outcomes(outcomes) => self.apply_outcomes(&outcomes, window, cx),
            UiEvent::Done => {
                self.waiting = None;
                if let Some(running) = self.running.take() {
                    self.push_log(LogKind::Section, &format!("—— {} 结束 ——", running.label));
                }
                if mem::take(&mut self.refresh_after) {
                    self.rows.clear();
                    self.start(Job::Refresh, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn apply_outcomes(
        &mut self,
        outcomes: &[HostOutcome],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let failed = outcomes
            .iter()
            .filter(|outcome| outcome.result.is_err())
            .count();
        for outcome in outcomes {
            if let Some(row) = self.rows.iter_mut().find(|row| row.host == outcome.host) {
                row.result = Some(
                    outcome
                        .result
                        .clone()
                        .map_err(|failure| failure.to_string()),
                );
            }
        }
        let note = if failed == 0 {
            Notification::success(format!("完成 {} 个", outcomes.len()))
        } else {
            Notification::warning(format!("{failed}/{} 个失败", outcomes.len()))
        };
        window.push_notification(note, cx);
    }

    /// 根域名下拉框的选项跟着域名列表变;选中的根域名没了就回到全部。
    fn refresh_zone_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let zones: BTreeSet<String> = self.rows.iter().map(row_zone).collect();
        if self
            .zone_filter
            .as_ref()
            .is_some_and(|zone| !zones.contains(zone))
        {
            self.zone_filter = None;
        }
        let index = self
            .zone_filter
            .as_ref()
            .and_then(|zone| zones.iter().position(|found| found == zone))
            .map_or(0, |index| index + 1);
        let mut items = vec![SharedString::from("全部根域名")];
        items.extend(zones.into_iter().map(SharedString::from));
        self.zone_select.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(Some(IndexPath::default().row(index)), window, cx);
        });
    }

    /// 筛选后看得见的行;操作只对看得见的勾选行生效,免得藏起来的被误操作。
    fn visible(&self) -> Vec<&HostRow> {
        self.rows
            .iter()
            .filter(|row| {
                self.zone_filter
                    .as_ref()
                    .is_none_or(|zone| &row_zone(row) == zone)
            })
            .filter(|row| match self.kind_filter {
                1 => row.kind == Some(HostKind::Web),
                2 => row.kind == Some(HostKind::Media),
                _ => true,
            })
            .filter(|row| match self.line_filter {
                1 => row.line == Some(Line::Preferred),
                2 => row.line.is_some_and(|line| line != Line::Preferred),
                _ => true,
            })
            .collect()
    }

    fn picked(&self) -> Vec<HostRow> {
        self.visible()
            .into_iter()
            .filter(|row| self.selected.contains(&row.host))
            .cloned()
            .collect()
    }

    fn filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.visible().len();
        h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .w(px(180.))
                    .child(Select::new(&self.zone_select).small()),
            )
            .child(
                TabBar::new("filter-kind")
                    .segmented()
                    .small()
                    .selected_index(self.kind_filter)
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.kind_filter = *index;
                        cx.notify();
                    }))
                    .child(Tab::new().label("全部类型"))
                    .child(Tab::new().label("网页"))
                    .child(Tab::new().label("视频")),
            )
            .child(
                TabBar::new("filter-line")
                    .segmented()
                    .small()
                    .selected_index(self.line_filter)
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.line_filter = *index;
                        cx.notify();
                    }))
                    .child(Tab::new().label("全部线路"))
                    .child(Tab::new().label("优选"))
                    .child(Tab::new().label("普通")),
            )
            .when(shown != self.rows.len(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{shown} / {}", self.rows.len())),
                )
            })
    }

    // ------------------------------------------------------------ 按钮

    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<String> = self.picked().into_iter().map(|row| row.host).collect();
        if hosts.is_empty() {
            return self.start(Job::Refresh, window, cx);
        }
        self.start(Job::Check(hosts), window, cx);
    }

    fn prepare_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (hosts, skipped): (Vec<HostRow>, Vec<HostRow>) = self
            .picked()
            .into_iter()
            .partition(|row| row.state.is_some());
        if !skipped.is_empty() {
            let names: Vec<String> = skipped.into_iter().map(|row| row.host).collect();
            window.push_notification(
                Notification::warning(format!("没有配置，需先添加：{}", names.join("、"))),
                cx,
            );
        }
        if hosts.is_empty() {
            return;
        }
        self.editing = None;
        self.start(
            Job::Prepare(hosts.into_iter().map(|row| row.host).collect()),
            window,
            cx,
        );
    }

    // ------------------------------------------------------------ 就地编辑配置

    fn panel_items(&self) -> Vec<SharedString> {
        let mut items = vec![SharedString::from("自动匹配（按源站 IP）")];
        items.extend(
            self.settings
                .servers
                .iter()
                .map(|server| SharedString::from(server.name.clone())),
        );
        items.push(SharedString::from("不用接口，手动加"));
        items
    }

    fn edit_host(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.as_deref() == Some(host) {
            self.editing = None;
            return cx.notify();
        }
        let Some(state) = self
            .rows
            .iter()
            .find(|row| row.host == host)
            .and_then(|row| row.state.clone())
        else {
            window.push_notification(Notification::warning("没有配置：用「添加域名」添加"), cx);
            return;
        };
        let set = |input: &Entity<InputState>,
                   value: String,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        };
        set(&self.edit_source, state.source.join(", "), window, cx);
        set(&self.edit_origin, state.origin.clone(), window, cx);
        if state.kind == HostKind::Media {
            self.load_buckets(&state.zone, state.bucket.clone(), window, cx);
        }
        set(
            &self.edit_url,
            state
                .path
                .as_ref()
                .map(|path| format!("https://{host}{path}"))
                .unwrap_or_default(),
            window,
            cx,
        );
        set(
            &self.edit_proxy,
            state.proxy.clone().unwrap_or_default(),
            window,
            cx,
        );
        set(
            &self.edit_site,
            match &state.site {
                SiteChoice::Auto => String::new(),
                SiteChoice::New => "新建".to_owned(),
                SiteChoice::Named(name) => name.clone(),
            },
            window,
            cx,
        );
        let items = self.panel_items();
        let index = match &state.panel {
            PanelChoice::Auto => 0,
            PanelChoice::Server(name) => self
                .settings
                .servers
                .iter()
                .position(|server| &server.name == name)
                .map_or(0, |index| index + 1),
            PanelChoice::Manual => items.len() - 1,
        };
        self.edit_panel.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(Some(IndexPath::default().row(index)), window, cx);
        });
        self.edit_error = None;
        self.editing = Some(host.to_owned());
        cx.notify();
    }

    /// 从 Cloudflare 读这个区域所在账号的桶,填进下拉框。
    fn load_buckets(
        &mut self,
        zone: &str,
        current: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items: Vec<SharedString> = current.iter().cloned().map(SharedString::from).collect();
        self.edit_bucket.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(current.as_ref().map(|_| IndexPath::default()), window, cx);
        });
        let token = self.settings.current_account.as_ref().and_then(|account| {
            KeyringSecretStore
                .get(&AppSettings::token_key(account))
                .ok()
                .flatten()
        });
        let Some(token) = token else {
            self.bucket_note = Some("没有令牌，读不了桶列表".to_owned());
            return;
        };
        self.bucket_note = Some("读取桶列表…".to_owned());
        let zone = zone.to_owned();
        let lookup = cx.background_spawn(async move {
            let client = CloudflareClient::new(&token);
            let zones = client.zones().map_err(|error| error.to_string())?;
            let found = zones
                .iter()
                .find(|found| found.name == zone)
                .ok_or_else(|| format!("令牌管不到 {zone}"))?;
            client
                .buckets(&found.account_id)
                .map_err(|error| error.to_string())
        });
        self._bucket_task = Some(
            cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
                let result = lookup.await;
                let _ = this.update_in(cx, |view, window, cx| {
                    match result {
                        Ok(buckets) => {
                            let index = current.as_ref().and_then(|current| {
                                buckets.iter().position(|bucket| bucket == current)
                            });
                            view.bucket_note =
                                buckets.is_empty().then(|| "账号里没有 R2 桶".to_owned());
                            let items: Vec<SharedString> =
                                buckets.into_iter().map(SharedString::from).collect();
                            view.edit_bucket.update(cx, |select, cx| {
                                select.set_items(items, window, cx);
                                select.set_selected_index(
                                    index.map(|index| IndexPath::default().row(index)),
                                    window,
                                    cx,
                                );
                            });
                        }
                        Err(error) => view.bucket_note = Some(format!("读不到桶列表：{error}")),
                    }
                    cx.notify();
                });
            }),
        );
    }

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.editing.clone() else {
            return;
        };
        let Some(mut state) = self
            .rows
            .iter()
            .find(|row| row.host == host)
            .and_then(|row| row.state.clone())
        else {
            return;
        };
        let before = state.clone();
        let text = |input: &Entity<InputState>, cx: &Context<Self>| {
            input.read(cx).value().trim().to_owned()
        };
        let result = match state.kind {
            HostKind::Web => {
                let mut source = Vec::new();
                let mut bad = Vec::new();
                for part in text(&self.edit_source, cx)
                    .split([',', '，', ' ', '、'])
                    .filter(|part| !part.is_empty())
                {
                    let is_ip = RecordType::for_address(part) != RecordType::Cname;
                    let name: Result<HostName, _> = part.parse();
                    match (is_ip, name) {
                        (true, _) => source.push(part.to_owned()),
                        (false, Ok(name)) => source.push(name.as_str().to_owned()),
                        (false, Err(_)) => bad.push(part.to_owned()),
                    }
                }
                let origin: Result<HostName, _> = text(&self.edit_origin, cx).parse();
                let zone_suffix = format!(".{}", state.zone);
                if !bad.is_empty() {
                    Err(format!("源站看不懂：{}", bad.join("、")))
                } else if source.is_empty() {
                    Err("源站必填".to_owned())
                } else {
                    match origin {
                        Ok(origin)
                            if origin.as_str() != host
                                && origin.as_str().ends_with(&zone_suffix) =>
                        {
                            state.source = source;
                            state.origin = origin.as_str().to_owned();
                            let index = self
                                .edit_panel
                                .read(cx)
                                .selected_index(cx)
                                .map_or(0, |index| index.row);
                            let servers = &self.settings.servers;
                            state.panel = if index == 0 {
                                PanelChoice::Auto
                            } else if index <= servers.len() {
                                PanelChoice::Server(servers[index - 1].name.clone())
                            } else {
                                PanelChoice::Manual
                            };
                            let proxy = text(&self.edit_proxy, cx);
                            if !proxy.is_empty() {
                                let parsed: Result<ProxyAddress, _> = proxy.parse();
                                match parsed {
                                    Ok(address) => state.proxy = Some(address.as_str().to_owned()),
                                    Err(error) => {
                                        self.edit_error = Some(error.to_string());
                                        return cx.notify();
                                    }
                                }
                            } else {
                                state.proxy = None;
                            }
                            let site = text(&self.edit_site, cx);
                            state.site = match site.as_str() {
                                "" => SiteChoice::Auto,
                                "新建" => SiteChoice::New,
                                name => SiteChoice::Named(name.to_owned()),
                            };
                            Ok(())
                        }
                        _ => Err(format!("回源域名要是 {} 下另一个子域名", state.zone)),
                    }
                }
            }
            HostKind::Media => {
                let bucket = self
                    .edit_bucket
                    .read(cx)
                    .selected_value()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let typed = text(&self.edit_url, cx);
                let url: Result<MediaUrl, _> = if typed.is_empty() {
                    host.parse()
                } else {
                    typed.parse()
                };
                match url {
                    Ok(url) if url.host.as_str() == host && !bucket.is_empty() => {
                        state.bucket = Some(bucket);
                        if url.path != state.path {
                            state.probe_object = None;
                        }
                        state.path = url.path;
                        Ok(())
                    }
                    Ok(_) if bucket.is_empty() => Err("选一个 R2 桶".to_owned()),
                    Ok(_) => Err(format!("文件网址要以 https://{host}/ 开头")),
                    Err(error) => Err(error.to_string()),
                }
            }
        };
        if let Err(error) = result {
            self.edit_error = Some(error);
            return cx.notify();
        }
        // 改了会影响 Cloudflare / 面板上设置的项,就要重新准备;只改演练文件不用
        let mut compare = state.clone();
        compare.path.clone_from(&before.path);
        let changed = compare != before;
        if changed {
            state.ready = false;
        }
        match self.store.save(&host, &state) {
            Ok(()) => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.host == host) {
                    row.state = Some(state);
                }
                self.editing = None;
                window.push_notification(
                    Notification::success(if changed && before.ready {
                        format!("已保存「{host}」，重新「准备」后生效")
                    } else {
                        format!("已保存「{host}」的配置")
                    }),
                    cx,
                );
            }
            Err(error) => self.edit_error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn editor_row(&self, row: &HostRow, cx: &mut Context<Self>) -> TableRow {
        let Some(state) = &row.state else {
            return TableRow::new();
        };
        let locked = false;
        let hint = if row.line == Some(Line::Preferred) {
            Some("正在走优选：改了要「退回」→「准备」→「上优选」才生效")
        } else if state.ready {
            Some("改了要重新「准备」")
        } else {
            None
        };
        let field = |label: &str, child: AnyElement| {
            v_flex()
                .gap_1()
                .flex_1()
                .child(div().text_sm().child(label.to_owned()))
                .child(child)
        };
        let fields = match state.kind {
            HostKind::Web => h_flex()
                .gap_3()
                .items_start()
                .child(field(
                    "源站（IP 或域名）",
                    Input::new(&self.edit_source)
                        .disabled(locked)
                        .into_any_element(),
                ))
                .child(field(
                    "回源域名",
                    Input::new(&self.edit_origin)
                        .disabled(locked)
                        .into_any_element(),
                ))
                .child(field(
                    "服务器",
                    Select::new(&self.edit_panel)
                        .disabled(locked)
                        .into_any_element(),
                ))
                .child(field(
                    "面板网站（空 = 自动，没有就新建）",
                    Input::new(&self.edit_site)
                        .disabled(locked)
                        .into_any_element(),
                ))
                .child(field(
                    "新建时反代到",
                    Input::new(&self.edit_proxy)
                        .disabled(locked)
                        .into_any_element(),
                )),
            HostKind::Media => h_flex()
                .gap_3()
                .items_start()
                .child(field(
                    "R2 桶",
                    v_flex()
                        .gap_1()
                        .child(
                            Select::new(&self.edit_bucket)
                                .placeholder("选择桶")
                                .disabled(locked),
                        )
                        .when_some(self.bucket_note.clone(), |this, note| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(note),
                            )
                        })
                        .into_any_element(),
                ))
                .child(field(
                    "演练文件网址（空 = 自动）",
                    Input::new(&self.edit_url)
                        .disabled(locked)
                        .into_any_element(),
                )),
        };
        let footer = {
            h_flex()
                .gap_2()
                .child(
                    Button::new("edit-save")
                        .small()
                        .primary()
                        .label("保存")
                        .on_click(cx.listener(|this, _, window, cx| this.save_edit(window, cx))),
                )
                .child(
                    Button::new("edit-cancel")
                        .small()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.editing = None;
                            cx.notify();
                        })),
                )
                .when_some(hint, |this, hint| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(hint),
                    )
                })
                .when_some(self.edit_error.clone(), |this, error| {
                    this.child(div().text_sm().text_color(cx.theme().danger).child(error))
                })
        };
        TableRow::new().child(
            TableCell::new().col_span(11).child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .w_full()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .child(fields)
                    .child(footer),
            ),
        )
    }

    fn confirm_then(
        &mut self,
        title: String,
        description: String,
        ok_text: &'static str,
        job: Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let job = Rc::new(job);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let job = Rc::clone(&job);
            alert
                .title(title.clone())
                .description(description.clone())
                .confirm()
                .ok_text(ok_text)
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let job = (*job).clone();
                    let _ = view.update(cx, |view, cx| view.start(job, window, cx));
                    true
                })
        });
    }

    fn switch_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.picked();
        let names = |rows: &[&HostRow]| {
            rows.iter()
                .map(|row| row.host.as_str())
                .collect::<Vec<_>>()
                .join("、")
        };
        let already: Vec<&HostRow> = rows
            .iter()
            .filter(|row| row.line == Some(Line::Preferred))
            .collect();
        let not_ready: Vec<&HostRow> = rows
            .iter()
            .filter(|row| row.line != Some(Line::Preferred) && !row.ready)
            .collect();
        if !already.is_empty() {
            self.push_log(
                LogKind::Warn,
                &format!("已在走优选，跳过：{}", names(&already)),
            );
        }
        let unready = not_ready.len();
        let ready: Vec<HostRow> = rows
            .into_iter()
            .filter(|row| row.line != Some(Line::Preferred))
            .collect();
        if ready.is_empty() {
            return cx.notify();
        }
        let media = ready.iter().any(|row| row.kind == Some(HostKind::Media));
        let mut description = SWITCH_NOTE.to_owned();
        if unready > 0 {
            let _ = write!(
                description,
                "{unready} 个未准备的先准备（等证书 5～10 分钟），准备通过才切。"
            );
        }
        if media {
            description.push_str("R2 域名切换时会中断几十秒。");
        }
        let hosts: Vec<String> = ready.into_iter().map(|row| row.host).collect();
        let title = format!("把 {} 个域名切到优选？", hosts.len());
        self.confirm_then(
            title,
            description,
            "切到优选",
            Job::Switch(hosts),
            window,
            cx,
        );
    }

    fn rollback_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<String> = self.picked().into_iter().map(|row| row.host).collect();
        if hosts.is_empty() {
            return;
        }
        let title = format!("把 {} 个域名改回普通线路？", hosts.len());
        let description = "保留已准备的配置。".to_owned();
        self.confirm_then(title, description, "退回", Job::Rollback(hosts), window, cx);
    }

    fn clean_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<String> = self.picked().into_iter().map(|row| row.host).collect();
        if hosts.is_empty() {
            return;
        }
        let title = format!("删掉 {} 个域名的准备工作？", hosts.len());
        let description =
            "删除自定义主机名、回源解析、转发规则和工具新建的面板网站；视频域名绑回 R2。还在走优选的先退回。"
                .to_owned();
        self.confirm_then(title, description, "清除", Job::Clean(hosts), window, cx);
    }

    fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.add_form.clone();
        form.update(cx, |form, cx| form.reset(window, cx));
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let submit_form = form.clone();
            let view = view.clone();
            dialog
                .title("添加域名")
                .w(px(640.))
                .child(form.clone())
                .footer(DialogFooter::new().child(
                    Button::new("add-start").primary().label("添加").on_click(
                        move |_, window, cx| {
                            let requests = submit_form.update(cx, |form, cx| form.parse(cx));
                            if let Some(requests) = requests {
                                window.close_dialog(cx);
                                let _ = view.update(cx, |view, cx| {
                                    view.start(Job::Add(requests), window, cx)
                                });
                            }
                        },
                    ),
                ))
        });
    }

    fn export_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text: Vec<String> = self
            .log
            .iter()
            .map(|line| {
                let mark = match line.kind {
                    LogKind::Section => "",
                    LogKind::Ok => "✓ ",
                    LogKind::Warn => "! ",
                    LogKind::Fail => "✗ ",
                };
                format!("{mark}{}", line.text)
            })
            .collect();
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        let folder = dirs::desktop_dir().unwrap_or_else(|| self.store.folder().to_path_buf());
        let path = folder.join(format!("优选工具日志-{seconds}.txt"));
        match fs::write(&path, text.join("\n")) {
            Ok(()) => {
                window.push_notification(
                    Notification::success(format!("日志已保存到 {}", path.display())),
                    cx,
                );
                cx.reveal_path(&path);
            }
            Err(error) => {
                window.push_notification(Notification::error(format!("日志保存失败：{error}")), cx)
            }
        }
    }

    // ------------------------------------------------------------ 升级

    fn check_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_spawn(async { GithubUpdates::new().newer_than(env!("CARGO_PKG_VERSION")) });
        self._update_task = Some(cx.spawn_in(window, async move |this, cx| {
            // 没网、被限流就当没有新版,不打扰
            if let Ok(Some(release)) = task.await {
                let _ = this.update(cx, |view, cx| {
                    view.update = Some(release);
                    cx.notify();
                });
            }
        }));
    }

    fn confirm_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(release) = &self.update else {
            return;
        };
        let title = format!("升级到 {}？", release.version);
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(title.clone())
                .description("下载完自动重启。")
                .confirm()
                .ok_text("升级")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |view, cx| view.run_update(window, cx));
                    true
                })
        });
    }

    fn run_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(release) = self.update.clone() else {
            return;
        };
        self.updating = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let bytes = GithubUpdates::new().download(&release)?;
            yx_adapters::install(&bytes)
        });
        self._update_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| match result {
                Ok(path) => {
                    cx.set_restart_path(path);
                    cx.restart();
                }
                Err(error) => {
                    view.updating = false;
                    window.push_notification(Notification::error(error.to_string()), cx);
                    cx.notify();
                }
            });
        }));
    }

    fn update_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let release = self.update.as_ref()?;
        let page = release.page.clone();
        Some(
            h_flex()
                .gap_1()
                .child(
                    Button::new("update")
                        .primary()
                        .small()
                        .label(if self.updating {
                            "下载中…".to_owned()
                        } else {
                            format!("升级到 {}", release.version)
                        })
                        .loading(self.updating)
                        .disabled(self.updating || self.running.is_some())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.confirm_update(window, cx)),
                        ),
                )
                .child(
                    Button::new("update-notes")
                        .ghost()
                        .small()
                        .label("更新内容")
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                ),
        )
    }

    // ------------------------------------------------------------ 画面

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page;
        h_flex()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Cloudflare 优选工具"),
            )
            .child(
                div().w(px(200.)).child(
                    Select::new(&self.account)
                        .placeholder("Cloudflare 账号")
                        .small()
                        .disabled(self.running.is_some()),
                ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "优选域名：{}",
                        if self.settings.preferred.is_empty() {
                            "未填"
                        } else {
                            &self.settings.preferred
                        }
                    )),
            )
            .child(div().flex_1())
            .children(self.update_button(cx))
            .child(
                TabBar::new("pages")
                    .segmented()
                    .small()
                    .selected_index(if page == Page::Domains { 0 } else { 1 })
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.page = if *index == 0 {
                            Page::Domains
                        } else {
                            Page::Settings
                        };
                        cx.notify();
                    }))
                    .child(Tab::new().label("域名"))
                    .child(Tab::new().label("设置")),
            )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.running.is_some();
        let picked = self.picked().len();
        let none = picked == 0;
        h_flex()
            .gap_2()
            .child(
                Button::new("add")
                    .primary()
                    .label("添加域名")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
            )
            .child(
                Button::new("check")
                    .label(if none { "全部检查" } else { "检查" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.check(window, cx))),
            )
            .child(
                Button::new("prepare")
                    .label("准备")
                    .disabled(busy || none)
                    .on_click(cx.listener(|this, _, window, cx| this.prepare_picked(window, cx))),
            )
            .child(
                Button::new("switch")
                    .label("上优选")
                    .disabled(busy || none)
                    .on_click(cx.listener(|this, _, window, cx| this.switch_picked(window, cx))),
            )
            .child(
                Button::new("rollback")
                    .label("退回")
                    .disabled(busy || none)
                    .on_click(cx.listener(|this, _, window, cx| this.rollback_picked(window, cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if none {
                        "未选择".to_owned()
                    } else {
                        format!("已选 {picked} 个")
                    }),
            )
            .child(
                Button::new("clean")
                    .danger()
                    .ghost()
                    .label("清除")
                    .disabled(busy || none)
                    .on_click(cx.listener(|this, _, window, cx| this.clean_picked(window, cx))),
            )
    }

    fn table(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            let text = if self.running.is_some() {
                "正在读取…"
            } else {
                "暂无域名"
            };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element();
        }
        let visible = self.visible();
        let all =
            !visible.is_empty() && visible.iter().all(|row| self.selected.contains(&row.host));
        let header = TableRow::new()
            .child(
                TableHead::new()
                    .w(px(44.))
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .child(
                        Checkbox::new("pick-all")
                            .checked(all)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                let shown: Vec<String> =
                                    this.visible().iter().map(|row| row.host.clone()).collect();
                                this.selected = if *checked {
                                    shown.into_iter().collect()
                                } else {
                                    BTreeSet::new()
                                };
                                cx.notify();
                            })),
                    ),
            )
            .child(
                TableHead::new()
                    .w(px(240.))
                    .min_w(px(240.))
                    .flex_shrink_0()
                    .child("域名"),
            )
            .child(
                TableHead::new()
                    .w(px(90.))
                    .min_w(px(90.))
                    .flex_shrink_0()
                    .child("类型"),
            )
            .child(
                TableHead::new()
                    .w(px(64.))
                    .min_w(px(64.))
                    .flex_shrink_0()
                    .child("线路"),
            )
            .child(
                TableHead::new()
                    .w(px(64.))
                    .min_w(px(64.))
                    .flex_shrink_0()
                    .child("已准备"),
            )
            .child(
                TableHead::new()
                    .w(px(72.))
                    .min_w(px(72.))
                    .flex_shrink_0()
                    .child("证书"),
            )
            .child(
                TableHead::new()
                    .w(px(120.))
                    .min_w(px(120.))
                    .flex_shrink_0()
                    .child("现在访问"),
            )
            .child(
                TableHead::new()
                    .w(px(110.))
                    .min_w(px(110.))
                    .flex_shrink_0()
                    .child("优选·电信"),
            )
            .child(
                TableHead::new()
                    .w(px(110.))
                    .min_w(px(110.))
                    .flex_shrink_0()
                    .child("优选·联通"),
            )
            .child(
                TableHead::new()
                    .w(px(110.))
                    .min_w(px(110.))
                    .flex_shrink_0()
                    .child("优选·移动"),
            )
            .child(TableHead::new().child("最近结果"));
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let rows: Vec<HostRow> = visible.into_iter().cloned().collect();
        let editing = self.editing.clone();
        let body = TableBody::new().children(rows.iter().flat_map(|row| {
            let host = row.host.clone();
            let picked = row.host.clone();
            let host_link = div()
                .id(SharedString::from(format!("host-{host}")))
                .cursor_pointer()
                .text_color(cx.theme().link)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.edit_host(&picked, window, cx)),
                )
                .child(row.host.clone());
            let carrier = |index: usize| {
                row.carriers
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| "-".to_owned())
            };
            let result = match &row.result {
                Some(Ok(())) => div().text_color(success).child("完成"),
                Some(Err(reason)) => div().text_color(danger).child(reason.clone()),
                None => div().child(""),
            };
            let line = TableRow::new()
                .child(
                    TableCell::new()
                        .w(px(44.))
                        .min_w(px(44.))
                        .flex_shrink_0()
                        .child(
                            Checkbox::new(SharedString::from(format!("pick-{host}")))
                                .checked(self.selected.contains(&row.host))
                                .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                    if *checked {
                                        this.selected.insert(host.clone());
                                    } else {
                                        this.selected.remove(&host);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    TableCell::new()
                        .w(px(240.))
                        .min_w(px(240.))
                        .flex_shrink_0()
                        .child(host_link),
                )
                .child(
                    TableCell::new()
                        .w(px(90.))
                        .min_w(px(90.))
                        .flex_shrink_0()
                        .child(row.kind_label()),
                )
                .child(
                    TableCell::new()
                        .w(px(64.))
                        .min_w(px(64.))
                        .flex_shrink_0()
                        .child(row.line_label()),
                )
                .child(
                    TableCell::new()
                        .w(px(64.))
                        .min_w(px(64.))
                        .flex_shrink_0()
                        .child(if row.ready { "是" } else { "否" }),
                )
                .child(
                    TableCell::new()
                        .w(px(72.))
                        .min_w(px(72.))
                        .flex_shrink_0()
                        .child(if row.certificate.is_empty() {
                            "-".to_owned()
                        } else {
                            row.certificate.clone()
                        }),
                )
                .child(
                    TableCell::new()
                        .w(px(120.))
                        .min_w(px(120.))
                        .flex_shrink_0()
                        .child(if row.now.is_empty() {
                            "-".to_owned()
                        } else {
                            row.now.clone()
                        }),
                )
                .child(
                    TableCell::new()
                        .w(px(110.))
                        .min_w(px(110.))
                        .flex_shrink_0()
                        .child(carrier(0)),
                )
                .child(
                    TableCell::new()
                        .w(px(110.))
                        .min_w(px(110.))
                        .flex_shrink_0()
                        .child(carrier(1)),
                )
                .child(
                    TableCell::new()
                        .w(px(110.))
                        .min_w(px(110.))
                        .flex_shrink_0()
                        .child(carrier(2)),
                )
                .child(TableCell::new().child(result));
            let mut elements = vec![line];
            if editing.as_deref() == Some(row.host.as_str()) {
                elements.push(self.editor_row(row, cx));
            }
            elements
        }));
        div()
            .id("hosts")
            .flex_1()
            .min_h(px(160.))
            .overflow_y_scrollbar()
            .child(
                Table::new()
                    .small()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(TableHeader::new().child(header))
                    .child(body),
            )
            .into_any_element()
    }

    fn log_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (ok, warn, fail, muted) = (
            theme.success,
            theme.warning,
            theme.danger,
            theme.muted_foreground,
        );
        let lines = self.log.iter().enumerate().map(|(index, line)| {
            let (mark, color) = match line.kind {
                LogKind::Section => ("", None),
                LogKind::Ok => ("✓ ", Some(ok)),
                LogKind::Warn => ("! ", Some(warn)),
                LogKind::Fail => ("✗ ", Some(fail)),
            };
            div()
                .id(("log-line", index))
                .text_sm()
                .when(line.kind == LogKind::Section, |this| {
                    this.font_weight(gpui_kit::FontWeight::SEMIBOLD).pt_1()
                })
                .when_some(color, |this, color| this.text_color(color))
                .child(format!("{mark}{}", line.text))
        });
        let status = match (&self.waiting, &self.running) {
            (Some(progress), _) => Some(format!(
                "{}({}:{:02})",
                progress.title,
                progress.seconds / 60,
                progress.seconds % 60
            )),
            (None, Some(running)) => Some(format!("正在{}…", running.label)),
            (None, None) => None,
        };
        v_flex()
            .h(px(240.))
            .gap_2()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("进度"),
                    )
                    .when_some(status, |this, status| {
                        this.child(Spinner::new().small())
                            .child(div().text_sm().text_color(muted).child(status))
                    })
                    .child(div().flex_1())
                    .when(self.running.is_some(), |this| {
                        this.child(
                            Button::new("cancel")
                                .small()
                                .outline()
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        )
                    })
                    .child(
                        Button::new("export-log")
                            .small()
                            .ghost()
                            .label("导出日志")
                            .disabled(self.log.is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_log(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("log")
                    .flex_1()
                    .track_scroll(&self.log_scroll)
                    .overflow_y_scroll()
                    .vertical_scrollbar(&self.log_scroll)
                    .child(v_flex().gap_0p5().children(lines)),
            )
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            Page::Settings => div()
                .flex_1()
                .min_h_0()
                .child(self.settings_view.clone())
                .into_any_element(),
            Page::Domains => v_flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .p_4()
                .child(self.toolbar(cx))
                .when(!self.rows.is_empty(), |this| this.child(self.filters(cx)))
                .child(self.table(cx))
                .child(self.log_panel(cx))
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.header(cx))
            .child(content)
    }
}

/// 一行所在的根域名:有配置就用配置里的区域,否则取最后两段。
fn row_zone(row: &HostRow) -> String {
    if let Some(state) = &row.state {
        return state.zone.clone();
    }
    let labels: Vec<&str> = row.host.rsplitn(3, '.').collect();
    match labels.as_slice() {
        [tld, name, ..] => format!("{name}.{tld}"),
        _ => row.host.clone(),
    }
}

fn account_items(settings: &AppSettings) -> Vec<SharedString> {
    settings
        .accounts
        .iter()
        .map(|name| SharedString::from(name.clone()))
        .collect()
}

fn current_index(settings: &AppSettings) -> Option<IndexPath> {
    let current = settings.current_account.as_ref()?;
    let row = settings.accounts.iter().position(|name| name == current)?;
    Some(IndexPath::default().row(row))
}

// ---------------------------------------------------------------- 后台线程的提问

/// 只回答一次:按钮、关闭各会触发一次回调,先到的算。
fn once<T: 'static>(reply: mpsc::Sender<T>) -> Rc<RefCell<Option<mpsc::Sender<T>>>> {
    Rc::new(RefCell::new(Some(reply)))
}

fn answer<T>(slot: &Rc<RefCell<Option<mpsc::Sender<T>>>>, value: T) {
    if let Some(reply) = slot.borrow_mut().take() {
        let _ = reply.send(value);
    }
}

fn open_confirm(
    question: &str,
    reply: mpsc::Sender<bool>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let slot = once(reply);
    let question = question.to_owned();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (yes, no, closed) = (Rc::clone(&slot), Rc::clone(&slot), Rc::clone(&slot));
        alert
            .title(question.clone())
            .confirm()
            .ok_text("是")
            .cancel_text("否")
            .on_ok(move |_, _, _| {
                answer(&yes, true);
                true
            })
            .on_cancel(move |_, _, _| {
                answer(&no, false);
                true
            })
            .on_close(move |_, _, _| answer(&closed, false))
    });
}

fn open_choice(
    title: &str,
    options: Vec<String>,
    reply: mpsc::Sender<Option<usize>>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let slot = once(reply);
    let title = title.to_owned();
    window.open_dialog(cx, move |dialog, _, _| {
        let closed = Rc::clone(&slot);
        let buttons = options.iter().enumerate().map(|(index, option)| {
            let picked = Rc::clone(&slot);
            Button::new(("choice", index))
                .w_full()
                .label(option.clone())
                .on_click(move |_, window, cx| {
                    answer(&picked, Some(index));
                    window.close_dialog(cx);
                })
        });
        dialog
            .title(title.clone())
            .w(px(520.))
            .child(v_flex().gap_2().children(buttons))
            .on_close(move |_, _, _| answer(&closed, None))
    });
}

fn open_text(
    title: &str,
    reply: mpsc::Sender<Option<String>>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let slot = once(reply);
    let title = title.to_owned();
    let input = cx.new(|cx| InputState::new(window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        let (submitted, closed) = (Rc::clone(&slot), Rc::clone(&slot));
        let value = input.clone();
        dialog
            .title(title.clone())
            .w(px(520.))
            .child(Input::new(&input))
            .footer(
                DialogFooter::new().child(Button::new("text-ok").primary().label("确定").on_click(
                    move |_, window, cx| {
                        let text = value.read(cx).value().trim().to_owned();
                        if !text.is_empty() {
                            answer(&submitted, Some(text));
                            window.close_dialog(cx);
                        }
                    },
                )),
            )
            .on_close(move |_, _, _| answer(&closed, None))
    });
}

// ---------------------------------------------------------------- 添加域名

/// 「添加域名」对话框的内容:网页一行一个域名,视频一行一个文件网址。
pub struct AddDomainsForm {
    tab: usize,
    web: Entity<TextareaState>,
    media: Entity<TextareaState>,
    error: Option<String>,
}

impl AddDomainsForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            tab: 0,
            web: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(8)
                    .placeholder("一行一个域名")
            }),
            media: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(8)
                    .placeholder("一行一个视频域名（或桶里文件的网址）")
            }),
            error: None,
        }
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.web
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.media
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// 读出要准备的域名;有看不懂的行就在表单里提示并返回 `None`。
    fn parse(&mut self, cx: &mut Context<Self>) -> Option<Vec<AddRequest>> {
        let separators = |c: char| c.is_whitespace() || ",，;；、".contains(c);
        let mut requests: Vec<AddRequest> = Vec::new();
        let mut bad = Vec::new();
        // 两个页签都读:网页和视频可以一次添加
        {
            let text = self.web.read(cx).value().to_string();
            for part in text.split(separators).filter(|part| !part.is_empty()) {
                let host: Result<HostName, _> = part.parse();
                match host {
                    Ok(host)
                        if !requests
                            .iter()
                            .any(|request| request.host() == host.as_str()) =>
                    {
                        requests.push(AddRequest::Web(host))
                    }
                    Ok(_) => {}
                    Err(_) => bad.push(part.to_owned()),
                }
            }
        }
        {
            let text = self.media.read(cx).value().to_string();
            for part in text
                .split(char::is_whitespace)
                .filter(|part| !part.is_empty())
            {
                let url: Result<MediaUrl, _> = part.parse();
                match url {
                    Ok(url)
                        if !requests
                            .iter()
                            .any(|request| request.host() == url.host.as_str()) =>
                    {
                        requests.push(AddRequest::Media(url))
                    }
                    Ok(_) => {}
                    Err(_) => bad.push(part.to_owned()),
                }
            }
        }
        self.error = if !bad.is_empty() {
            Some(format!("无法识别：{}", bad.join("、")))
        } else if requests.is_empty() {
            Some("未填写".to_owned())
        } else {
            None
        };
        cx.notify();
        self.error.is_none().then_some(requests)
    }
}

impl Render for AddDomainsForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(
                TabBar::new("add-kind")
                    .segmented()
                    .selected_index(self.tab)
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.tab = *index;
                        cx.notify();
                    }))
                    .child(Tab::new().label("网页"))
                    .child(Tab::new().label("视频（R2）")),
            )
            .child(if self.tab == 0 {
                Textarea::new(&self.web)
            } else {
                Textarea::new(&self.media)
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
    }
}
