use yx_core::{HostKind, HostReport, HostState, KnownHost, Line};

/// 域名表里的一行。检查之前,线路和访问结果是空的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostRow {
    pub host: String,
    pub kind: Option<HostKind>,
    pub ready: bool,
    /// 视频演练用的文件路径。
    pub path: Option<String>,
    pub line: Option<Line>,
    /// 本机保存的配置;只在 Cloudflare 上发现、没用本工具添加的没有。
    pub state: Option<HostState>,
    pub certificate: String,
    pub now: String,
    pub carriers: Vec<String>,
    /// 最近一次操作的结果:`Ok` 是完成,`Err` 是原因。
    pub result: Option<Result<(), String>>,
}

impl HostRow {
    #[must_use]
    pub fn from_known(known: &KnownHost) -> Self {
        Self {
            host: known.host.clone(),
            kind: known.state.as_ref().map(|state| state.kind),
            ready: known.state.as_ref().is_some_and(|state| state.ready),
            path: known.state.as_ref().and_then(|state| state.path.clone()),
            line: None,
            state: known.state.clone(),
            certificate: String::new(),
            now: String::new(),
            carriers: Vec::new(),
            result: None,
        }
    }

    pub fn apply(&mut self, report: &HostReport) {
        self.line = Some(report.line);
        self.ready = report.ready;
        self.certificate.clone_from(&report.certificate);
        self.now = compact(&report.now);
        self.carriers = report
            .carriers
            .iter()
            .map(|carrier| compact(&carrier.text))
            .collect();
    }

    #[must_use]
    pub fn kind_label(&self) -> &'static str {
        self.kind.map_or("-", HostKind::label)
    }

    #[must_use]
    pub fn line_label(&self) -> &'static str {
        match self.line {
            Some(Line::Preferred) => "优选",
            Some(Line::Normal) => "普通",
            None => "-",
        }
    }
}

/// 表格里放得下的写法:「525（Cloudflare 报错 525）」→「525」,「403（Cloudflare 报错 1000）」→「403 · CF1000」。
fn compact(text: &str) -> String {
    let Some((status, rest)) = text.split_once("（Cloudflare 报错 ") else {
        return text.to_owned();
    };
    let code = rest.trim_end_matches('）');
    if code == status {
        status.to_owned()
    } else {
        format!("{status} · CF{code}")
    }
}
