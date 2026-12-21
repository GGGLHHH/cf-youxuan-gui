use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::ChannelMsg;
use russh::client::{self, Handle};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key};
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

/// 要连的服务器。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// 登录方式。私钥是整段粘贴进来的文本。
#[derive(Clone, PartialEq, Eq)]
pub enum SshAuth {
    Password(String),
    Key {
        pem: String,
        passphrase: Option<String>,
    },
}

/// 连不上的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshError {
    /// 第一次连这台服务器,要用户确认指纹。
    UnknownHost {
        fingerprint: String,
    },
    Failed(String),
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownHost { fingerprint } => {
                write!(f, "第一次连接这台服务器，指纹是 {fingerprint}")
            }
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// 一个已登录的 SSH 连接。自带一个单线程的异步运行时,对外是同步的。
pub struct SshSession {
    runtime: Runtime,
    handle: Handle<HostKeyCheck>,
    sudo: bool,
}

/// 指纹核对:记过的必须一致;没记过的只接受用户确认过的那个。看到的指纹放进 `seen`。
struct HostKeyCheck {
    known: Option<String>,
    trust: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for HostKeyCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fingerprint = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(HashAlg::Sha256).to_string()
            }
            PublicKeyOrCertificate::Certificate(certificate) => certificate
                .public_key()
                .fingerprint(HashAlg::Sha256)
                .to_string(),
        };
        let accepted = match &self.known {
            Some(known) => *known == fingerprint,
            None => self.trust.as_deref() == Some(fingerprint.as_str()),
        };
        *self.seen.lock().expect("指纹锁只在这里用，不会中毒") = Some(fingerprint);
        Ok(accepted)
    }
}

fn known_fingerprint(file: &Path, host_id: &str) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    text.lines().find_map(|line| {
        let (host, fingerprint) = line.split_once(' ')?;
        (host == host_id).then(|| fingerprint.trim().to_owned())
    })
}

fn remember(file: &Path, host_id: &str, fingerprint: &str) -> Result<(), SshError> {
    let failed = |error: io::Error| SshError::Failed(format!("记不下服务器指纹：{error}"));
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut known = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(failed)?;
    writeln!(known, "{host_id} {fingerprint}").map_err(failed)
}

impl SshSession {
    /// 连上并登录。第一次连某台服务器时返回 [`SshError::UnknownHost`],用户确认后把指纹放进 `trust` 再连一次。
    ///
    /// # Errors
    /// 连不上、指纹不对、登录失败。
    ///
    /// # Panics
    /// 不会:指纹锁只在本函数和握手回调里用,回调不会 panic。
    pub fn connect(
        target: &SshTarget,
        auth: &SshAuth,
        known_hosts: &Path,
        trust: Option<&str>,
    ) -> Result<Self, SshError> {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| SshError::Failed(error.to_string()))?;
        let host_id = format!("{}:{}", target.host, target.port);
        let known = known_fingerprint(known_hosts, &host_id);
        let seen = Arc::new(Mutex::new(None));
        let check = HostKeyCheck {
            known: known.clone(),
            trust: trust.map(str::to_owned),
            seen: Arc::clone(&seen),
        };
        let config = Arc::new(client::Config {
            inactivity_timeout: Some(Duration::from_secs(120)),
            ..client::Config::default()
        });
        let address = (target.host.clone(), target.port);
        let connected = runtime.block_on(async {
            timeout(
                Duration::from_secs(20),
                client::connect(config, address, check),
            )
            .await
        });
        let mut handle = match connected {
            Err(_) => {
                return Err(SshError::Failed(
                    "SSH 连不上：超时，检查 IP、端口和防火墙".to_owned(),
                ));
            }
            Ok(Ok(handle)) => handle,
            Ok(Err(error)) => {
                let seen = seen.lock().expect("指纹锁只在这里用，不会中毒").clone();
                return Err(match (seen, &known) {
                    (Some(_), Some(_)) => SshError::Failed(
                        "服务器指纹变了，可能连到了别的机器；确认没问题的话，在「设置」里删掉这台服务器再重新添加".to_owned(),
                    ),
                    (Some(fingerprint), None) => SshError::UnknownHost { fingerprint },
                    (None, _) => SshError::Failed(format!("SSH 连不上：{error}")),
                });
            }
        };
        if known.is_none()
            && let Some(fingerprint) = seen.lock().expect("指纹锁只在这里用，不会中毒").clone()
        {
            remember(known_hosts, &host_id, &fingerprint)?;
        }
        let user = target.user.clone();
        let login = runtime.block_on(async {
            match auth {
                SshAuth::Password(password) => {
                    handle.authenticate_password(user, password.clone()).await
                }
                SshAuth::Key { pem, passphrase } => {
                    let key = decode_secret_key(pem.trim(), passphrase.as_deref())
                        .map_err(russh::Error::Keys)?;
                    let hash = handle.best_supported_rsa_hash().await?.flatten();
                    handle
                        .authenticate_publickey(
                            user,
                            PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                        )
                        .await
                }
            }
        });
        match login {
            Ok(result) if result.success() => {}
            Ok(_) => {
                return Err(SshError::Failed(
                    "SSH 登录失败：用户名、密码或私钥不对".to_owned(),
                ));
            }
            Err(russh::Error::Keys(error)) => {
                let hint = if matches!(
                    auth,
                    SshAuth::Key {
                        passphrase: None,
                        ..
                    }
                ) {
                    "私钥读不了：如果私钥有密码，请填上私钥密码"
                } else {
                    "私钥读不了：格式不对，或私钥密码不对"
                };
                return Err(SshError::Failed(format!("{hint}({error})")));
            }
            Err(error) => return Err(SshError::Failed(format!("SSH 登录失败：{error}"))),
        }
        Ok(Self {
            runtime,
            handle,
            sudo: target.user != "root",
        })
    }

    /// 在服务器上执行命令,`input` 从标准输入送进去。退出码不是 0 时返回错误说明。
    ///
    /// # Errors
    /// 执行失败或超时。
    pub fn run(&self, command: &str, input: &str) -> Result<String, String> {
        let full = if self.sudo {
            format!("sudo -n {command}")
        } else {
            command.to_owned()
        };
        let work = async {
            let mut channel = self.handle.channel_open_session().await?;
            channel.exec(true, full.as_bytes().to_vec()).await?;
            channel.data(input.as_bytes()).await?;
            channel.eof().await?;
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let mut code = None;
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                    ChannelMsg::ExtendedData { data, .. } => stderr.extend_from_slice(&data),
                    ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                    _ => {}
                }
            }
            Ok::<_, russh::Error>((code, stdout, stderr))
        };
        let outcome = self
            .runtime
            .block_on(async { timeout(Duration::from_secs(90), work).await });
        let (code, stdout, stderr) = match outcome {
            Err(_) => return Err(format!("服务器上执行超时：{command}")),
            Ok(Err(error)) => return Err(format!("服务器上执行失败：{error}")),
            Ok(Ok(result)) => result,
        };
        let stdout = String::from_utf8_lossy(&stdout).into_owned();
        if code == Some(0) {
            return Ok(stdout);
        }
        let stderr = String::from_utf8_lossy(&stderr);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        let short: String = detail.chars().take(200).collect();
        Err(format!(
            "服务器上执行失败：{}",
            if short.is_empty() { command } else { &short }
        ))
    }

    /// 读服务器上的文件;读不了返回 `None`。
    #[must_use]
    pub fn read(&self, path: &str) -> Option<String> {
        self.run(&format!("cat {path}"), "").ok()
    }

    /// 在服务器上用 curl 访问 `url`。参数从标准输入传给 curl,密钥不会出现在服务器的进程列表里。
    ///
    /// # Errors
    /// curl 失败。
    pub fn curl(&self, url: &str, options: &[(String, String)]) -> Result<String, String> {
        let mut config = format!("url = \"{}\"\n", escape(url));
        for (key, value) in options {
            let _ = writeln!(config, "{key} = \"{}\"", escape(value));
        }
        self.run("curl -sk --noproxy '*' --max-time 60 -K -", &config)
    }
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 指纹文件放在设置文件夹里。
#[must_use]
pub fn known_hosts_file(folder: &Path) -> PathBuf {
    folder.join("known_hosts")
}
