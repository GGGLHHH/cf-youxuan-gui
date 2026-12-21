//! 用保存的令牌在桶里放、找、删一个演练文件:cargo run -p yx-adapters --example r2_probe -- <账号名> <账号 id> <桶>

use std::env;

use yx_adapters::{AppSettings, CloudflareClient, KeyringSecretStore};
use yx_core::{CloudflareApi as _, SecretStore as _};

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let [_, account, account_id, bucket] = arguments.as_slice() else {
        eprintln!("用法:r2_probe <账号名> <账号 id> <桶>");
        return;
    };
    let token = KeyringSecretStore
        .get(&AppSettings::token_key(account))
        .ok()
        .flatten()
        .expect("令牌");
    let client = CloudflareClient::new(&token);
    println!("放之前:{:?}", client.sample_object(account_id, bucket));
    let key = "youxuan-probe-test.txt";
    println!(
        "放:{:?}",
        client.put_object(account_id, bucket, key, "优选工具演练文件 test")
    );
    println!("放之后:{:?}", client.sample_object(account_id, bucket));
    println!("删:{:?}", client.delete_object(account_id, bucket, key));
    println!("删之后:{:?}", client.sample_object(account_id, bucket));
}
