/// 创建 Cloudflare 令牌的页面。
pub const TOKEN_PAGE: &str = "https://dash.cloudflare.com/profile/api-tokens";

/// 令牌要的一项权限,写法和 Cloudflare 创建令牌页面一致。
pub struct PermissionSpec {
    /// Zone 或 Account 策略。
    pub policy: &'static str,
    pub group: &'static str,
    pub name: &'static str,
    pub level: &'static str,
    pub usage: &'static str,
}

const fn spec(
    policy: &'static str,
    group: &'static str,
    name: &'static str,
    level: &'static str,
    usage: &'static str,
) -> PermissionSpec {
    PermissionSpec {
        policy,
        group,
        name,
        level,
        usage,
    }
}

pub const TOKEN_PERMISSIONS: [PermissionSpec; 7] = [
    spec("Zone", "DNS 和区域", "区域", "读取", "必须"),
    spec("Zone", "DNS 和区域", "DNS", "编辑", "必须"),
    spec("Zone", "DNS 和区域", "区域设置", "编辑", "必须"),
    spec("Zone", "Cache 和性能", "SSL 和证书", "编辑", "必须"),
    spec("Zone", "应用安全性", "区域 WAF", "编辑", "视频"),
    spec("Zone", "开发人员平台", "Cloud Connector", "编辑", "视频"),
    spec("Account", "开发人员平台", "Workers R2 存储", "编辑", "视频"),
];

/// 创建令牌的步骤。
pub const TOKEN_STEPS: [&str; 5] = [
    "打开令牌页面，点「创建令牌」",
    "策略选「从头开始」",
    "Zone 策略：包括「所有区域」，搜索并勾选下表 Zone 行",
    "添加新策略 → 添加新 Account 策略，勾选 Workers R2 存储",
    "创建后复制令牌，粘贴到下方",
];

pub const SAAS_NOTE: &str = "网页需在 SSL/TLS → 自定义主机名 点一次「启用」。";

/// 宝塔开启 API 的步骤(照宝塔 11 自带的指引);本机 IP 那一步带复制按钮。
pub const BT_API_STEPS: [&str; 3] = [
    "宝塔「面板设置」→ API接口：打开开关，点「API接口配置」",
    "「IP白名单」填本机 IP：",
    "复制「接口密钥」，填到下方",
];

/// 1Panel v2.5 起的步骤:每把 API Key 单独设白名单,默认 3 个月过期。
pub const ONE_PANEL_API_STEPS: [&str; 3] = [
    "1Panel「面板设置」→ API Key → 创建 API Key",
    "IP 白名单选「指定 IP」，填本机 IP：",
    "创建后点「详情」复制密钥，填到下方（默认 3 个月过期）",
];

/// 本机 IP 在第几步(从 0 数)。
pub const IP_STEP: usize = 1;

pub const PANEL_URL_HINT: &str = "浏览器打开面板的地址，去掉安全入口路径";

pub const SSH_NOTE: &str = "宝塔需开启 API 且白名单含 127.0.0.1；1Panel 无需设置。";

pub const SWITCH_NOTE: &str = "优选不一定更快，可随时退回。";
