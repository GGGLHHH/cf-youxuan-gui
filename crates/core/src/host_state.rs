use crate::dns_record::DnsRecord;
use crate::panel::PanelSite;
use crate::panel_choice::PanelChoice;
use crate::site_choice::SiteChoice;

/// 网页(源站在自己的服务器上)还是视频(文件在 R2 上)。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    Web,
    Media,
}

impl HostKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Web => "网页",
            Self::Media => "视频（R2）",
        }
    }
}

/// 本机为一个域名记下的东西:准备到哪一步、切换前的原始解析(退回时照着还原)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostState {
    pub kind: HostKind,
    /// 所在的 Cloudflare 区域名。
    pub zone: String,
    /// 回源域名。
    pub origin: String,
    /// 网页的源站地址(IP 或域名);空着就在准备时从解析里认。
    pub source: Vec<String>,
    /// 网页往面板里加回源域名时用哪台服务器。
    pub panel: PanelChoice,
    /// 回源域名加到面板里的哪个网站。
    pub site: SiteChoice,
    /// 新建网站时反向代理到这里(规整过的地址);空着建静态网站。
    pub proxy: Option<String>,
    /// 工具在面板里新建的网站;清除时一起删掉。
    pub created_site: Option<PanelSite>,
    /// 工具签的源服务器证书编号;清除时吊销。
    pub origin_certificate: Option<String>,
    pub bucket: Option<String>,
    /// 视频用来演练的文件路径。
    pub path: Option<String>,
    /// 桶是空的时工具放进去的演练文件(对象名);清除时删掉。
    pub probe_object: Option<String>,
    pub ready: bool,
    /// 切换时用的优选域名。
    pub target: Option<String>,
    /// 这个域名原本直接绑在 R2 上;清除时要绑回去。
    pub bound: bool,
    pub original: Vec<DnsRecord>,
}

impl HostState {
    /// 刚开始准备时的样子。
    #[must_use]
    pub fn started(kind: HostKind, zone: &str, origin: &str) -> Self {
        Self {
            kind,
            zone: zone.to_owned(),
            origin: origin.to_owned(),
            source: Vec::new(),
            panel: PanelChoice::Auto,
            site: SiteChoice::Auto,
            proxy: None,
            created_site: None,
            origin_certificate: None,
            bucket: None,
            path: None,
            probe_object: None,
            ready: false,
            target: None,
            bound: false,
            original: Vec::new(),
        }
    }

    /// 演练访问用的路径。
    #[must_use]
    pub fn probe_path(&self) -> &str {
        self.path.as_deref().unwrap_or("/")
    }
}
