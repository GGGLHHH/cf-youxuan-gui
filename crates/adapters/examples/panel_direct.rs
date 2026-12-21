//! 直连面板冒烟测试:cargo run -p yx-adapters --example panel_direct -- <bt|1panel> <面板地址> <API 密钥>

use std::env;

use yx_adapters::{BtPanel, OnePanel};
use yx_core::Panel;

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let [_, kind, url, key] = arguments.as_slice() else {
        eprintln!("用法:panel_direct <bt|1panel> <面板地址> <API 密钥>");
        return;
    };
    let panel: Box<dyn Panel> = if kind == "bt" {
        Box::new(BtPanel::new_direct(url, key))
    } else {
        Box::new(OnePanel::new_direct(url, key))
    };
    match panel.sites() {
        Ok(sites) => {
            println!("{} 个网站", sites.len());
            for site in &sites {
                println!("{} {} {:?}", site.id, site.name, panel.domains(site));
            }
        }
        Err(error) => println!("失败:{error}"),
    }
}
