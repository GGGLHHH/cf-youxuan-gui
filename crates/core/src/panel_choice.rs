/// 往面板里加回源域名时用哪台服务器。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PanelChoice {
    /// 按源站 IP 找已保存的服务器,找不到再问。
    #[default]
    Auto,
    /// 不用接口,自己去面板里加。
    Manual,
    /// 指定的服务器名称。
    Server(String),
}
