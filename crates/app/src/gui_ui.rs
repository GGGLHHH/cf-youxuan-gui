use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Sender;
use yx_core::{Failure, HostOutcome, HostReport, KnownHost, Ui};

/// 后台线程发给界面的消息。带 `reply` 的是在等人回答。
pub enum UiEvent {
    Section(String),
    Ok(String),
    Warn(String),
    Fail(String),
    /// 正在等某件事;`None` 表示等完了。
    Waiting(Option<WaitProgress>),
    Confirm {
        question: String,
        reply: mpsc::Sender<bool>,
    },
    Choose {
        title: String,
        options: Vec<String>,
        reply: mpsc::Sender<Option<usize>>,
    },
    AskText {
        title: String,
        reply: mpsc::Sender<Option<String>>,
    },
    Hosts(Vec<KnownHost>),
    Report(HostReport),
    Outcomes(Vec<HostOutcome>),
    Done,
}

/// 等待的进度。
#[derive(Clone, Debug)]
pub struct WaitProgress {
    pub title: String,
    pub seconds: u64,
}

/// 后台线程里的 [`Ui`]:把话发给界面,要回答时停下来等。
#[derive(Clone)]
pub struct GuiUi {
    events: Sender<UiEvent>,
    cancel: Arc<AtomicBool>,
}

impl GuiUi {
    #[must_use]
    pub fn new(events: Sender<UiEvent>, cancel: Arc<AtomicBool>) -> Self {
        Self { events, cancel }
    }

    pub fn send(&self, event: UiEvent) {
        // 界面关了就没人收,丢掉即可
        let _ = self.events.send_blocking(event);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Ui for GuiUi {
    fn section(&self, title: &str) {
        self.send(UiEvent::Section(title.to_owned()));
    }

    fn ok(&self, text: &str) {
        self.send(UiEvent::Ok(text.to_owned()));
    }

    fn warn(&self, text: &str) {
        self.send(UiEvent::Warn(text.to_owned()));
    }

    fn fail(&self, text: &str) {
        self.send(UiEvent::Fail(text.to_owned()));
    }

    fn confirm(&self, question: &str) -> bool {
        if self.cancelled() {
            return false;
        }
        let (reply, answer) = mpsc::channel();
        self.send(UiEvent::Confirm {
            question: question.to_owned(),
            reply,
        });
        answer.recv().unwrap_or(false)
    }

    fn choose(&self, title: &str, options: &[String]) -> Option<usize> {
        if self.cancelled() {
            return None;
        }
        let (reply, answer) = mpsc::channel();
        self.send(UiEvent::Choose {
            title: title.to_owned(),
            options: options.to_vec(),
            reply,
        });
        answer.recv().ok().flatten()
    }

    fn ask_text(&self, title: &str) -> Option<String> {
        if self.cancelled() {
            return None;
        }
        let (reply, answer) = mpsc::channel();
        self.send(UiEvent::AskText {
            title: title.to_owned(),
            reply,
        });
        answer.recv().ok().flatten()
    }

    fn wait(
        &self,
        title: &str,
        timeout: Duration,
        every: Duration,
        check: &mut dyn FnMut() -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        let started = Instant::now();
        loop {
            if self.cancelled() {
                self.send(UiEvent::Waiting(None));
                return Err(Failure::Cancelled);
            }
            if check()? {
                self.send(UiEvent::Waiting(None));
                return Ok(true);
            }
            if started.elapsed() >= timeout {
                self.send(UiEvent::Waiting(None));
                return Ok(false);
            }
            let next = Instant::now() + every;
            while Instant::now() < next {
                if self.cancelled() {
                    break;
                }
                let progress = WaitProgress {
                    title: title.to_owned(),
                    seconds: started.elapsed().as_secs(),
                };
                self.send(UiEvent::Waiting(Some(progress)));
                thread::sleep(
                    next.saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(1)),
                );
            }
        }
    }
}
