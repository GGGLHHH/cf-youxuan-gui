use std::io::{self, ErrorKind, Read as _, Write as _};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustls::crypto::aws_lc_rs;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::Value;
use ureq::Agent;
use yx_core::{Network, NetworkError, Probe, RecordType, cloudflare_error_of};

use crate::hex;

const CLOUDFLARE_DNS: &str = "https://cloudflare-dns.com/dns-query";
const ALIDNS: &str = "https://dns.alidns.com/resolve";
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// 一个文件最多读这么多就算数,够比对内容。
const MAX_BODY: usize = 64 * 1024 * 1024;

/// 用 DNS over HTTPS 查解析,自己建 TLS 连接去访问:不受本机 DNS 和代理软件改写的影响。
#[derive(Clone)]
pub struct DohNetwork {
    agent: Agent,
    tls: Arc<ClientConfig>,
}

impl Default for DohNetwork {
    fn default() -> Self {
        Self::new()
    }
}

impl DohNetwork {
    /// # Panics
    /// 不会:aws-lc-rs 支持默认的 TLS 版本。
    #[must_use]
    pub fn new() -> Self {
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(aws_lc_rs::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("aws-lc-rs 支持默认的 TLS 版本")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            agent,
            tls: Arc::new(tls),
        }
    }

    /// 本机现在的公网出口 IP;查不到返回 `None`。面板白名单要填它。
    #[must_use]
    pub fn public_ip(&self) -> Option<String> {
        let mut response = self
            .agent
            .get("https://www.cloudflare.com/cdn-cgi/trace")
            .call()
            .ok()?;
        let body = response.body_mut().read_to_string().ok()?;
        body.lines()
            .find_map(|line| line.strip_prefix("ip="))
            .map(str::to_owned)
    }

    fn ask(
        &self,
        server: &str,
        name: &str,
        kind: &RecordType,
        subnet: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let mut request = self
            .agent
            .get(server)
            .header("accept", "application/dns-json")
            .query("name", name)
            .query("type", kind.as_str());
        if let Some(subnet) = subnet {
            request = request.query("edns_client_subnet", subnet);
        }
        let mut response = request.call().map_err(|error| error.to_string())?;
        let document: Value = response
            .body_mut()
            .read_json()
            .map_err(|error| error.to_string())?;
        let code = kind.code().map(u64::from);
        Ok(document["Answer"]
            .as_array()
            .map(|answers| {
                answers
                    .iter()
                    .filter(|answer| answer["type"].as_u64() == code)
                    .filter_map(|answer| answer["data"].as_str())
                    .map(|data| data.trim_matches('"').trim_end_matches('.').to_owned())
                    .collect()
            })
            .unwrap_or_default())
    }

    fn fetch(&self, host: &str, path: &str, address: &str) -> Result<(u16, Vec<u8>), Probe> {
        let ip: IpAddr = address.parse().map_err(|_| Probe::failed("地址不对"))?;
        let socket = TcpStream::connect_timeout(&SocketAddr::new(ip, 443), PROBE_TIMEOUT)
            .map_err(|error| Probe::failed(&format!("连接失败({:?})", error.kind())))?;
        let _ = socket.set_read_timeout(Some(PROBE_TIMEOUT));
        let _ = socket.set_write_timeout(Some(PROBE_TIMEOUT));
        let server_name =
            ServerName::try_from(host.to_owned()).map_err(|_| Probe::failed("域名不对"))?;
        let connection = ClientConnection::new(Arc::clone(&self.tls), server_name)
            .map_err(|error| Probe::failed(&format!("连接失败({error})")))?;
        let mut stream = StreamOwned::new(connection, socket);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| tls_failure(&error))?;
        let mut raw = Vec::new();
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    raw.extend_from_slice(&buffer[..count]);
                    if raw.len() > MAX_BODY {
                        break;
                    }
                }
                // 服务器没发 close_notify 就关连接,很常见,当作读完
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => break,
                Err(error) => return Err(tls_failure(&error)),
            }
        }
        parse_response(&raw).ok_or_else(|| Probe::failed("返回了看不懂的内容"))
    }
}

fn tls_failure(error: &io::Error) -> Probe {
    let is_certificate = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|inner| matches!(inner, rustls::Error::InvalidCertificate(_)));
    if is_certificate {
        Probe::failed("证书无效")
    } else {
        Probe::failed(&format!("连接失败({:?})", error.kind()))
    }
}

/// 拆出状态码和响应体;支持 chunked。
fn parse_response(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
            chunked = true;
        }
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok();
        }
    }
    let body = if chunked {
        decode_chunked(body)
    } else {
        let end = length.map_or(body.len(), |length| length.min(body.len()));
        body[..end].to_vec()
    };
    Some((status, body))
}

fn decode_chunked(mut rest: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    while let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") {
        let size_text = String::from_utf8_lossy(&rest[..line_end]);
        let size_hex = size_text.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        rest = &rest[line_end + 2..];
        if size == 0 || rest.len() < size {
            body.extend_from_slice(&rest[..size.min(rest.len())]);
            break;
        }
        body.extend_from_slice(&rest[..size]);
        rest = rest.get(size + 2..).unwrap_or_default();
    }
    body
}

impl Network for DohNetwork {
    fn lookup(
        &self,
        name: &str,
        kind: &RecordType,
        subnet: Option<&str>,
    ) -> Result<Vec<String>, NetworkError> {
        let servers: &[&str] = if subnet.is_some() {
            &[ALIDNS]
        } else {
            &[CLOUDFLARE_DNS, ALIDNS]
        };
        let mut last_error = String::new();
        for _ in 0..3 {
            for server in servers {
                match self.ask(server, name, kind, subnet) {
                    Ok(values) => return Ok(values),
                    Err(error) => last_error = error,
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
        Err(NetworkError(format!(
            "查询 {name} 的解析失败：{last_error}"
        )))
    }

    fn probe(&self, host: &str, path: &str, address: Option<&str>) -> Probe {
        let address = match address {
            Some(address) => address.to_owned(),
            None => match self.lookup(host, &RecordType::A, None) {
                Ok(addresses) => match addresses.into_iter().next() {
                    Some(address) => address,
                    None => return Probe::failed("没有解析"),
                },
                Err(error) => return Probe::failed(&error.0),
            },
        };
        match self.fetch(host, path, &address) {
            Ok((status, body)) => Probe {
                status,
                digest: hex::sha256(&body),
                size: body.len(),
                cloudflare_error: cloudflare_error_of(status, &body),
                error: String::new(),
            },
            Err(failed) => failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_and_chunked_bodies() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(parse_response(plain), Some((200, b"hello".to_vec())));
        let chunked = b"HTTP/1.1 403 Forbidden\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nerror\r\n6\r\n code:\r\n0\r\n\r\n";
        assert_eq!(
            parse_response(chunked),
            Some((403, b"error code:".to_vec()))
        );
    }
}
