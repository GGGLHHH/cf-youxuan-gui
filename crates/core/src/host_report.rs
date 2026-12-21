/// 一个域名现在走哪条线路。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Normal,
    Preferred,
}

/// 一家运营商的优选地址访问结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarrierResult {
    pub carrier: String,
    pub text: String,
}

/// 「检查」的结果,只读。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostReport {
    pub host: String,
    pub line: Line,
    pub ready: bool,
    /// 证书状态:有效、待验证,没有自定义主机名时为空。
    pub certificate: String,
    /// 按现在的解析访问的结果。
    pub now: String,
    pub carriers: Vec<CarrierResult>,
}
