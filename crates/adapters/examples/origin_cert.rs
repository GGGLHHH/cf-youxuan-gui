//! 用保存的令牌签一张源服务器证书看看:cargo run -p yx-adapters --example origin_cert -- <账号名> <区域> <主机名>

use std::{env, slice};

use yx_adapters::{AppSettings, CloudflareClient, KeyringSecretStore};
use yx_core::{CloudflareApi as _, SecretStore as _};

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let [_, account, zone_name, host] = arguments.as_slice() else {
        eprintln!("用法:origin_cert <账号名> <区域> <主机名>");
        return;
    };
    let token = KeyringSecretStore
        .get(&AppSettings::token_key(account))
        .ok()
        .flatten()
        .expect("令牌");
    let client = CloudflareClient::new(&token);
    let zones = client.zones().expect("区域");
    let zone = zones
        .iter()
        .find(|zone| &zone.name == zone_name)
        .expect("找得到区域");
    match client.create_origin_certificate(zone, slice::from_ref(host)) {
        Ok(certificate) => {
            println!(
                "证书第一行:{}",
                certificate.certificate.lines().next().unwrap_or_default()
            );
            println!(
                "证书行数:{} 私钥第一行:{}",
                certificate.certificate.lines().count(),
                certificate.private_key.lines().next().unwrap_or_default()
            );
        }
        Err(error) => println!("失败:{error}"),
    }
}
