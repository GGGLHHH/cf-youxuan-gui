/// 用 HTTPS 访问一次的结果。`error` 非空表示没拿到响应。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub status: u16,
    /// 响应体的 SHA-256,用来比较两条线路拿到的是不是同一个文件。
    pub digest: String,
    pub size: usize,
    /// Cloudflare 自己的报错号,如 1000、525。
    pub cloudflare_error: String,
    pub error: String,
}

impl Probe {
    /// 没拿到响应。
    #[must_use]
    pub fn failed(error: &str) -> Self {
        Self {
            error: error.to_owned(),
            ..Self::default()
        }
    }

    /// 给人看的结果:状态码,或报错。
    #[must_use]
    pub fn text(&self) -> String {
        if !self.error.is_empty() {
            return self.error.clone();
        }
        if self.cloudflare_error.is_empty() {
            self.status.to_string()
        } else {
            format!(
                "{}（Cloudflare 报错 {}）",
                self.status, self.cloudflare_error
            )
        }
    }

    /// 没拿到响应,或者是 Cloudflare 的报错页。
    #[must_use]
    pub fn is_broken(&self) -> bool {
        !self.error.is_empty() || !self.cloudflare_error.is_empty()
    }

    /// 换条线路之后,结果和原来一样才算通。原来就打不开时,只要不是错误就行。
    #[must_use]
    pub fn matches(&self, base: &Self) -> bool {
        if self.is_broken() {
            return false;
        }
        if base.is_broken() {
            return self.status < 500;
        }
        self.status == base.status
    }
}

/// 从状态码和响应体里认出 Cloudflare 的报错号;不是 Cloudflare 报错返回空字符串。
#[must_use]
pub fn cloudflare_error_of(status: u16, body: &[u8]) -> String {
    let head = String::from_utf8_lossy(&body[..body.len().min(6000)]);
    for marker in ["error code: ", "cf-error-code\">"] {
        if let Some(position) = head.find(marker) {
            let digits: String = head[position + marker.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if (3..=4).contains(&digits.len()) {
                return digits;
            }
        }
    }
    if (520..=530).contains(&status) {
        status.to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> Probe {
        Probe {
            status: code,
            ..Probe::default()
        }
    }

    #[test]
    fn matches_compares_with_the_current_line() {
        assert!(status(200).matches(&status(200)));
        assert!(!status(403).matches(&status(200)));
        let blocked = Probe {
            cloudflare_error: "1000".to_owned(),
            ..status(403)
        };
        assert!(!blocked.matches(&status(403)));
        assert!(!Probe::failed("证书无效").matches(&status(200)));
        assert!(status(302).matches(&Probe::failed("没有解析")));
    }

    #[test]
    fn cloudflare_error_numbers() {
        assert_eq!(cloudflare_error_of(525, b"error code: 525"), "525");
        assert_eq!(cloudflare_error_of(403, b"error code: 1000"), "1000");
        assert_eq!(cloudflare_error_of(522, b"<html>"), "522");
        assert_eq!(cloudflare_error_of(403, b"forbidden"), "");
    }
}
