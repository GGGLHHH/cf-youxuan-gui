use std::error::Error;
use std::fmt;

use crate::failure::Failure;
use crate::origin_certificate::OriginCertificate;
use crate::panel_choice::PanelChoice;

/// 面板里的一个网站。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelSite {
    pub id: u64,
    pub name: String,
}

/// 面板操作失败,文字是给人看的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelError(pub String);

impl fmt::Display for PanelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for PanelError {}

/// 宝塔、1Panel 这类服务器面板:给网站加域名。
pub trait Panel {
    fn name(&self) -> &str;
    fn sites(&self) -> Result<Vec<PanelSite>, PanelError>;
    /// 网站上挂着的域名,小写。
    fn domains(&self, site: &PanelSite) -> Result<Vec<String>, PanelError>;
    fn add_domain(&self, site: &PanelSite, domain: &str) -> Result<(), PanelError>;
    /// 新建网站,主域名是 `domain`;给了 `proxy` 就建反向代理网站,否则建静态网站。
    fn create_site(&self, domain: &str, proxy: Option<&str>) -> Result<PanelSite, PanelError>;
    /// 给网站装上证书并开启 HTTPS(HTTP 照常可用)。
    fn enable_https(
        &self,
        site: &PanelSite,
        certificate: &OriginCertificate,
    ) -> Result<(), PanelError>;
    /// 删掉网站(只删工具自己新建的)。
    fn delete_site(&self, site: &PanelSite) -> Result<(), PanelError>;
}

/// 要往面板里加域名时,由它决定连哪台服务器;返回 `None` 表示用户自己去面板里加。
pub trait PanelProvider {
    /// `source` 是源站地址,`choice` 是这个域名配置里选的服务器;自动匹配时同一组地址只问一次。
    ///
    /// # Errors
    /// 连不上面板,或用户取消。
    fn panel_for(
        &self,
        source: &[String],
        choice: &PanelChoice,
    ) -> Result<Option<Box<dyn Panel>>, Failure>;
}

/// 挂着 `host` 的网站;精确的优先,其次是能匹配它的通配域名。
///
/// # Errors
/// 读不了面板。
pub fn find_site(panel: &dyn Panel, host: &str) -> Result<Option<PanelSite>, PanelError> {
    let wildcard = host
        .split_once('.')
        .map(|(_, parent)| format!("*.{parent}"));
    let mut fallback = None;
    for site in panel.sites()? {
        let names = panel.domains(&site)?;
        if names.iter().any(|name| name == host) || site.name.eq_ignore_ascii_case(host) {
            return Ok(Some(site));
        }
        let matches_wildcard = wildcard
            .as_ref()
            .is_some_and(|wildcard| names.contains(wildcard));
        if matches_wildcard && fallback.is_none() {
            fallback = Some(site);
        }
    }
    Ok(fallback)
}

/// 确保网站上挂着这些域名;返回新加上的。
///
/// # Errors
/// 面板报错,或者面板说加好了却查不到。
pub fn ensure_domains(
    panel: &dyn Panel,
    site: &PanelSite,
    domains: &[&str],
) -> Result<Vec<String>, PanelError> {
    let mut added = Vec::new();
    for domain in domains {
        if panel.domains(site)?.iter().any(|name| name == domain) {
            continue;
        }
        panel.add_domain(site, domain)?;
        if !panel.domains(site)?.iter().any(|name| name == domain) {
            return Err(PanelError(format!(
                "{}说加好了，但网站「{}」的域名列表里没有 {domain}",
                panel.name(),
                site.name
            )));
        }
        added.push((*domain).to_owned());
    }
    Ok(added)
}

/// 把 `origin` 加到 `host` 所在的网站上,返回网站名。已经有了就不动。
///
/// # Errors
/// 找不到网站、面板报错,或者面板说加好了却查不到。
pub fn add_origin(panel: &dyn Panel, host: &str, origin: &str) -> Result<String, PanelError> {
    let site = find_site(panel, host)?
        .ok_or_else(|| PanelError(format!("{}里没有找到 {host} 的网站", panel.name())))?;
    if !panel.domains(&site)?.iter().any(|name| name == origin) {
        panel.add_domain(&site, origin)?;
        if !panel.domains(&site)?.iter().any(|name| name == origin) {
            return Err(PanelError(format!(
                "{}说加好了，但网站的域名列表里没有 {origin}",
                panel.name()
            )));
        }
    }
    Ok(site.name)
}
