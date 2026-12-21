/// 回源域名加到面板里的哪个网站。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SiteChoice {
    /// 找挂着这个域名的网站,没有就新建。
    #[default]
    Auto,
    /// 新建一个静态网站。
    New,
    /// 指定的网站名称。
    Named(String),
}
