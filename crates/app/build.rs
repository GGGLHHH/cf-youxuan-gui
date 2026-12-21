//! Windows 上把图标和版本信息编进 exe。

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/app.rc");
    println!("cargo:rerun-if-changed=../../packaging/icon/app.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let _ = embed_resource::compile("../../packaging/windows/app.rc", embed_resource::NONE)
            .manifest_optional();
    }
}
