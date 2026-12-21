# 指南要求、但只有 nightly rustfmt 支持的三项
google_fmt := "imports_granularity=Module,hex_literal_case=Lower,format_macro_matchers=true"

lint:
    cargo fmt --all -- --check
    cargo +nightly fmt --all -- --check --config {{google_fmt}}
    cargo clippy --workspace --all-targets --all-features -- -D warnings

fmt:
    cargo fmt --all
    cargo +nightly fmt --all -- --config {{google_fmt}}

test:
    cargo test --workspace

# Windows 上打包:release exe 放到 dist/
package-windows:
    cargo build --release --locked -p cf-youxuan
    mkdir -p dist
    cp target/release/cf-youxuan.exe "dist/CF优选工具.exe"
