/// Cloudflare 签的源服务器证书,装到网站上给回源用。
#[derive(Clone, PartialEq, Eq)]
pub struct OriginCertificate {
    /// Cloudflare 上的证书编号;清除时按它吊销。
    pub id: String,
    pub certificate: String,
    pub private_key: String,
}
