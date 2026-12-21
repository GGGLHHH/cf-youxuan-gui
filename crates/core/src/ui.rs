use std::time::Duration;

use crate::failure::Failure;

/// 用例和人打交道的地方:报告进度、问问题、等。
pub trait Ui {
    /// 开始处理一个域名。
    fn section(&self, title: &str);
    fn ok(&self, text: &str);
    fn warn(&self, text: &str);
    fn fail(&self, text: &str);
    /// 是 / 否。关掉对话框算「否」。
    fn confirm(&self, question: &str) -> bool;
    /// 从几项里选一项;取消返回 `None`。
    fn choose(&self, title: &str, options: &[String]) -> Option<usize>;
    /// 让人输入一行字;取消返回 `None`。
    fn ask_text(&self, title: &str) -> Option<String>;
    /// 每隔 `every` 运行一次 `check`,直到它返回 `true`(得到 `Ok(true)`)或超过 `timeout`(`Ok(false)`)。
    /// `check` 的错误原样返回;用户取消时返回 [`Failure::Cancelled`]。
    ///
    /// # Errors
    /// `check` 报错,或用户取消。
    fn wait(
        &self,
        title: &str,
        timeout: Duration,
        every: Duration,
        check: &mut dyn FnMut() -> Result<bool, Failure>,
    ) -> Result<bool, Failure>;
}
