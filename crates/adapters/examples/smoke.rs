//! 只读冒烟测试:查解析、按优选地址访问、SSH 上服务器列 1Panel 网站。
//! 用法:cargo run -p yx-adapters --example smoke -- <域名> [<私钥文件> <服务器IP> <scratch 文件夹>]

use std::path::Path;
use std::{env, fs};

use yx_adapters::{
    DohNetwork, OnePanel, SshAuth, SshError, SshSession, SshTarget, known_hosts_file,
};
use yx_core::{Network, Panel, RecordType, preferred_addresses};

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let Some(domain) = arguments.get(1) else {
        eprintln!("用法:smoke <域名> [<私钥文件> <服务器IP> <scratch 文件夹>]");
        return;
    };
    let network = DohNetwork::new();
    println!(
        "A video = {:?}",
        network.lookup(domain, &RecordType::Cname, None)
    );
    println!(
        "preferred = {:?}",
        preferred_addresses(&network, "cf.090227.xyz")
    );
    let probe = network.probe(domain, "/", None);
    println!(
        "probe video = {} size={} digest={}",
        probe.text(),
        probe.size,
        &probe.digest[..8.min(probe.digest.len())]
    );
    println!(
        "probe bad cert = {}",
        network.probe(domain, "/", Some("1.1.1.1")).text()
    );
    println!("public ip = {:?}", network.public_ip());
    let [_, _, key_file, host, folder] = arguments.as_slice() else {
        return;
    };
    let pem = fs::read_to_string(key_file).expect("读私钥");
    let target = SshTarget {
        host: host.clone(),
        port: 22,
        user: "root".to_owned(),
    };
    let auth = SshAuth::Key {
        pem,
        passphrase: None,
    };
    let known = known_hosts_file(Path::new(folder));
    let session = match SshSession::connect(&target, &auth, &known, None) {
        Err(SshError::UnknownHost { fingerprint }) => {
            println!("first time: {fingerprint}");
            SshSession::connect(&target, &auth, &known, Some(&fingerprint)).expect("确认指纹后连接")
        }
        other => other.expect("连接"),
    };
    let panel = OnePanel::try_new_over_ssh(session).expect("1Panel");
    let sites = panel.sites().expect("网站");
    for site in &sites {
        println!("site {} {} {:?}", site.id, site.name, panel.domains(site));
    }
    let wrong = SshAuth::Password("wrong-password".to_owned());
    println!(
        "wrong password = {:?}",
        SshSession::connect(&target, &wrong, &known, None).err()
    );
}
