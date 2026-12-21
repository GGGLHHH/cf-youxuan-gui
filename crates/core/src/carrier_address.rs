use crate::network::{Network, NetworkError};
use crate::record_type::RecordType;

/// 三家运营商各用一个网段去问 DNS,拿到各自会分到的优选地址。
pub const CARRIERS: [(&str, &str); 3] = [
    ("电信", "202.96.128.0/24"),
    ("联通", "210.21.196.0/24"),
    ("移动", "120.196.165.0/24"),
];

/// 一家运营商会分到的优选地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarrierAddress {
    pub carrier: String,
    pub address: String,
}

/// 优选域名在三家运营商各取一个地址;某一家查不到就跳过,一家都没有才报错。
///
/// # Errors
/// 三家都查不到地址。
pub fn preferred_addresses(
    network: &dyn Network,
    domain: &str,
) -> Result<Vec<CarrierAddress>, NetworkError> {
    let mut found = Vec::new();
    let mut last_error = None;
    for (carrier, subnet) in CARRIERS {
        match network.lookup(domain, &RecordType::A, Some(subnet)) {
            Ok(addresses) => {
                let first_ip = addresses
                    .into_iter()
                    .find(|address| RecordType::for_address(address) == RecordType::A);
                if let Some(address) = first_ip {
                    found.push(CarrierAddress {
                        carrier: carrier.to_owned(),
                        address,
                    });
                }
            }
            Err(error) => last_error = Some(error),
        }
    }
    if found.is_empty() {
        let detail = last_error
            .map(|error| format!(":{error}"))
            .unwrap_or_default();
        return Err(NetworkError(format!(
            "优选域名 {domain} 解析不到任何地址{detail}"
        )));
    }
    Ok(found)
}
