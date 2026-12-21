use crate::dns_record::MARK;

/// 区域 WAF 自定义规则集(http_request_firewall_custom 阶段的入口)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ruleset {
    pub id: String,
    pub rules: Vec<WafRule>,
}

/// 一条 WAF 自定义规则。`action_parameters` 原样保存成 JSON 文本,工具不解读它。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WafRule {
    pub id: Option<String>,
    pub action: String,
    pub action_parameters: Option<String>,
    pub enabled: bool,
    pub expression: String,
    pub description: String,
}

impl WafRule {
    /// 把只管 `host` 的规则复制一份给 `origin`;和 `host` 无关的返回 `None`。
    #[must_use]
    pub fn copy_for_origin(&self, host: &str, origin: &str) -> Option<Self> {
        let quoted = format!("\"{host}\"");
        if !self.expression.contains(&quoted) {
            return None;
        }
        let description: String = format!("{MARK} {origin}:{}", self.description)
            .chars()
            .take(100)
            .collect();
        Some(Self {
            id: None,
            expression: self.expression.replace(&quoted, &format!("\"{origin}\"")),
            description,
            ..self.clone()
        })
    }

    /// 是工具给 `origin` 复制出来的。
    #[must_use]
    pub fn is_copy_for(&self, origin: &str) -> bool {
        self.description.starts_with(&format!("{MARK} {origin}:"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(expression: &str) -> WafRule {
        WafRule {
            id: Some("1".to_owned()),
            action: "block".to_owned(),
            action_parameters: None,
            enabled: true,
            expression: expression.to_owned(),
            description: String::new(),
        }
    }

    #[test]
    fn copies_only_rules_for_the_exact_host() {
        let original = rule("(http.host eq \"m.example.com\" and x)");
        let copy = original
            .copy_for_origin("m.example.com", "m-origin.example.com")
            .unwrap();
        assert_eq!(
            copy.expression,
            "(http.host eq \"m-origin.example.com\" and x)"
        );
        assert_eq!(copy.id, None);
        assert!(copy.is_copy_for("m-origin.example.com"));
        let other = rule("(http.host eq \"xm.example.com\")");
        assert_eq!(other.copy_for_origin("m.example.com", "o"), None);
    }
}
