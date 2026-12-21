//! 顶部按钮仅打开 Codex App。登录状态由应用自行管理。

#[cfg(windows)]
mod windows_app;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Foreground,
    Background,
    NoWindow,
    Unconfirmed,
}

impl Outcome {
    pub(crate) fn audit_message(&self) -> &'static str {
        match self {
            Self::Foreground => "[手动打开] Codex App 窗口已在前台",
            Self::Background => "[手动打开] 已找到窗口，未能切换到前台",
            Self::NoWindow => "[手动打开] Codex App 正在运行，未找到主窗口",
            Self::Unconfirmed => "[手动打开] 尚未确认 Codex App 已打开",
        }
    }
}

#[cfg(windows)]
pub(crate) fn open() -> Result<Outcome, String> {
    use std::sync::Mutex;

    // 只串行化顶部请求，不让多个 WebView 调用同时提交启动命令。
    static OPENING: Mutex<()> = Mutex::new(());
    let _request = OPENING.try_lock().map_err(|_| "正在打开 Codex，请稍候。")?;
    let _apartment = windows_app::Apartment::init()?;
    let mut desktop = windows_app::Desktop::discover()?;
    open_desktop(&mut desktop, std::thread::sleep)
}

#[cfg(not(windows))]
pub(crate) fn open() -> Result<Outcome, String> {
    Err("此功能仅支持 Windows。".into())
}

#[cfg(any(windows, test))]
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
enum Presence<W> {
    Stopped,
    Running,
    Window(W),
}

#[cfg(any(windows, test))]
trait DesktopApp {
    type Window;
    fn inspect(&mut self) -> Result<Presence<Self::Window>, String>;
    fn launch(&mut self) -> Result<(), String>;
    fn focus(&self, window: Self::Window) -> Result<Outcome, String>;
}

#[cfg(any(windows, test))]
fn open_desktop<D: DesktopApp>(
    app: &mut D,
    mut sleep: impl FnMut(Duration),
) -> Result<Outcome, String> {
    let timeout = match app.inspect()? {
        Presence::Window(window) => return app.focus(window),
        Presence::Running => Duration::from_secs(3),
        Presence::Stopped => {
            app.launch()?;
            Duration::from_secs(15)
        }
    };
    let deadline = Instant::now() + timeout;
    let interval = Duration::from_millis(150);
    let mut last = Outcome::Unconfirmed;
    // 只观察，不会因窗口出现较慢或原进程退出而重新启动应用。
    for _ in 0..timeout.as_millis() / interval.as_millis() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        sleep(remaining.min(interval));
        last = match app.inspect()? {
            Presence::Window(window) => return app.focus(window),
            Presence::Running => Outcome::NoWindow,
            Presence::Stopped => Outcome::Unconfirmed,
        };
        if Instant::now() >= deadline {
            break;
        }
    }
    Ok(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockApp {
        states: std::vec::IntoIter<Presence<Outcome>>,
        launches: usize,
    }

    impl DesktopApp for MockApp {
        type Window = Outcome;

        fn inspect(&mut self) -> Result<Presence<Self::Window>, String> {
            Ok(self.states.next().unwrap_or(Presence::Stopped))
        }

        fn launch(&mut self) -> Result<(), String> {
            self.launches += 1;
            Ok(())
        }

        fn focus(&self, result: Outcome) -> Result<Outcome, String> {
            Ok(result)
        }
    }

    fn simulate(states: Vec<Presence<Outcome>>) -> (Outcome, usize, Duration) {
        let mut app = MockApp {
            states: states.into_iter(),
            launches: 0,
        };
        let mut waited = Duration::ZERO;
        let result = open_desktop(&mut app, |delay| waited += delay).unwrap();
        (result, app.launches, waited)
    }

    #[test]
    fn existing_window_only_gets_focus_even_if_windows_denies_it() {
        for outcome in [Outcome::Foreground, Outcome::Background] {
            assert_eq!(
                simulate(vec![Presence::Window(outcome)]),
                (outcome, 0, Duration::ZERO)
            );
        }
    }

    #[test]
    fn running_app_is_never_relaunched() {
        use Presence::*;
        let (result, launches, _) = simulate(vec![Running, Window(Outcome::Foreground)]);
        assert_eq!((result, launches), (Outcome::Foreground, 0));
        let (result, launches, _) = simulate(vec![Running, Stopped]);
        assert_eq!((result, launches), (Outcome::Unconfirmed, 0));
        let running = (0..30).map(|_| Running).collect();
        let (result, launches, waited) = simulate(running);
        assert_eq!((result, launches), (Outcome::NoWindow, 0));
        assert!(waited <= Duration::from_secs(3));
    }

    #[test]
    fn cold_start_is_requested_once_and_success_requires_a_window() {
        use Presence::*;
        let (result, launches, _) =
            simulate(vec![Stopped, Stopped, Running, Window(Outcome::Foreground)]);
        assert_eq!((result, launches), (Outcome::Foreground, 1));
        let (result, launches, waited) = simulate(vec![Stopped]);
        assert_eq!((result, launches), (Outcome::Unconfirmed, 1));
        assert!(waited <= Duration::from_secs(15));
    }
}
