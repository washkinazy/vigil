//! StatusNotifierItem client. The daemon owns every timer and policy decision.
use ksni::{
    Orientation, TrayMethods,
    menu::{CheckmarkItem, StandardItem},
};
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc;
use vigil_core::{Request, Status, markup};

fn label(s: &Status) -> String {
    if let Some(caffeine) = &s.caffeine {
        caffeine.remaining_seconds.map_or_else(
            || "Keep awake".into(),
            |n| format!("Keep awake — {} min", n.div_ceil(60)),
        )
    } else if let Some(reason) = s.inhibitors.first() {
        format!("Paused: {}", reason.reason)
    } else {
        "Automatic".into()
    }
}
fn heading(s: &Status) -> String {
    format!(
        "Vigil — {}{}",
        label(s),
        if s.dry_run { " (dry-run)" } else { "" }
    )
}
fn tooltip_details(s: &Status) -> String {
    let title_reason = s.caffeine.is_none().then(|| s.inhibitors.first()).flatten();
    let mut lines = Vec::new();
    for inhibitor in &s.inhibitors {
        if inhibitor.id == "caffeine"
            || title_reason.is_some_and(|first| first.reason == inhibitor.reason)
            || lines.contains(&inhibitor.reason)
        {
            continue;
        }
        lines.push(inhibitor.reason.clone());
    }
    lines.extend(
        s.health
            .iter()
            .map(|(backend, error)| format!("{backend}: {error}")),
    );
    markup(&lines.join("\n"))
}

struct Indicator {
    status: Option<Status>,
    error: Option<String>,
    pending: bool,
    commands: mpsc::Sender<Request>,
}
impl Indicator {
    fn keep_awake(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.caffeine.is_some())
    }
    fn available(&self) -> bool {
        self.status.is_some() && !self.pending
    }
    fn send(&mut self, command: Request) {
        if self.available() {
            match self.commands.try_send(command) {
                Ok(()) => self.pending = true,
                Err(_) => self.error = Some("Tray command queue unavailable".into()),
            }
        }
    }
    fn label(&self) -> String {
        let Some(status) = &self.status else {
            return "Vigil — Unavailable".into();
        };
        heading(status)
    }
}
impl ksni::Tray for Indicator {
    fn id(&self) -> String {
        "vigil".into()
    }
    fn title(&self) -> String {
        self.label()
    }
    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.send(Request::Toggle);
    }
    fn scroll(&mut self, delta: i32, orientation: Orientation, _xdg_token: Option<String>) {
        if !matches!(orientation, Orientation::Vertical) || delta == 0 {
            return;
        }
        if delta > 0 && !self.keep_awake() {
            self.send(Request::KeepAwake { seconds: None });
        } else if delta < 0 && self.keep_awake() {
            self.send(Request::Automatic);
        }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        icons(
            self.keep_awake()
                || self
                    .status
                    .as_ref()
                    .is_some_and(|s| !s.inhibitors.is_empty()),
            self.status.is_none(),
        )
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.label(),
            description: self.error.as_deref().map(markup).unwrap_or_else(|| {
                self.status
                    .as_ref()
                    .map(tooltip_details)
                    .unwrap_or_default()
            }),
            ..Default::default()
        }
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let mut menu = vec![
            CheckmarkItem {
                label: "Keep awake".into(),
                checked: self.keep_awake(),
                enabled: self.available(),
                activate: Box::new(|tray: &mut Self, _| tray.send(Request::Toggle)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
        ];
        if let Some(seconds) = self
            .status
            .as_ref()
            .and_then(|s| s.caffeine.as_ref())
            .and_then(|c| c.remaining_seconds)
        {
            menu.push(
                StandardItem {
                    label: format!("Keep awake: {} min remaining", seconds.div_ceil(60)),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        }
        menu.extend([30, 60, 90].into_iter().map(|minutes| {
            StandardItem {
                label: format!("Keep awake for {minutes} minutes"),
                enabled: self.available(),
                activate: Box::new(move |tray: &mut Self, _| {
                    tray.send(Request::KeepAwake {
                        seconds: Some(minutes * 60),
                    })
                }),
                ..Default::default()
            }
            .into()
        }));
        menu
    }
}

// Pre-rendered SVGs provide antialiased icons at native panel sizes without runtime dependencies.
fn icons(disabled: bool, unavailable: bool) -> Vec<ksni::Icon> {
    macro_rules! images {
        ($name:literal) => {
            [
                (
                    16,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-16.argb")).as_slice(),
                ),
                (
                    22,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-22.argb")).as_slice(),
                ),
                (
                    24,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-24.argb")).as_slice(),
                ),
                (
                    32,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-32.argb")).as_slice(),
                ),
                (
                    48,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-48.argb")).as_slice(),
                ),
            ]
        };
    }
    let images = if unavailable {
        images!("unavailable")
    } else if disabled {
        images!("disabled")
    } else {
        images!("enabled")
    };
    images
        .into_iter()
        .map(|(size, data)| ksni::Icon {
            width: size,
            height: size,
            data: data.to_vec(),
        })
        .collect()
}

pub async fn run(path: PathBuf) -> Result<(), String> {
    let executable = crate::watcher::Executable::current()?;
    let (commands, mut received) = mpsc::channel(8);
    let handle = Indicator {
        status: None,
        error: None,
        pending: false,
        commands,
    }
    .assume_sni_available(true)
    // Tray actions only send daemon requests and never present a window.
    .xdg_token_timeout(Duration::ZERO)
    .spawn()
    .await
    .map_err(|e| format!("start tray: {e}"))?;
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    loop {
        let command = tokio::select! {
            _ = terminate.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            command = received.recv() => command.ok_or("tray connection closed")?,
            _ = interval.tick() => {
                if executable.replaced() { break; }
                if handle.is_stopped() { return Err("tray connection closed".into()); }
                Request::Status
            }
        };
        let response = crate::request(&path, command).await;
        handle
            .update(move |tray| {
                tray.pending = false;
                match response {
                    Ok(response) => {
                        tray.status = response.status;
                        tray.error = None;
                    }
                    Err(error) => {
                        tray.status = None;
                        tray.error = Some(error);
                    }
                }
            })
            .await;
    }
    handle.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status {
            idle_hint: None,
            dry_run: false,
            idle_seconds: 0,
            inhibitors: vec![],
            timers: vec![],
            steps: vec![],
            health: Default::default(),
            last_action: None,
            caffeine: None,
        }
    }
    use ksni::Tray;
    fn indicator() -> (Indicator, mpsc::Receiver<Request>) {
        let (commands, received) = mpsc::channel(8);
        (
            Indicator {
                status: Some(status()),
                error: None,
                pending: false,
                commands,
            },
            received,
        )
    }
    #[tokio::test]
    async fn activation_and_timed_menu_send_daemon_commands_without_optimism() {
        let (mut tray, mut received) = indicator();
        tray.activate(0, 0, None);
        assert!(matches!(received.recv().await, Some(Request::Toggle)));
        assert!(tray.pending);
        assert!(!tray.keep_awake());
        tray.pending = false;
        let menu = tray.menu();
        assert!(
            !menu
                .iter()
                .any(|item| matches!(item, ksni::MenuItem::Submenu(_)))
        );
        for (item, seconds) in menu[2..].iter().zip([1800, 3600, 5400]) {
            tray.pending = false;
            let ksni::MenuItem::Standard(item) = item else {
                panic!("missing duration")
            };
            (item.activate)(&mut tray, None);
            assert!(
                matches!(received.recv().await, Some(Request::KeepAwake { seconds: Some(n) }) if n == seconds)
            );
        }
    }
    #[tokio::test]
    async fn scroll_sets_manual_state_and_does_not_extend_a_timed_pause() {
        let (mut tray, mut received) = indicator();
        tray.scroll(1, Orientation::Horizontal, None);
        tray.scroll(0, Orientation::Vertical, None);
        tray.scroll(-1, Orientation::Vertical, None);
        assert!(received.try_recv().is_err());
        tray.scroll(120, Orientation::Vertical, None);
        assert!(matches!(
            received.recv().await,
            Some(Request::KeepAwake { seconds: None })
        ));
        tray.pending = false;
        tray.status.as_mut().unwrap().caffeine = Some(vigil_core::CaffeineStatus {
            remaining_seconds: Some(61),
        });
        tray.scroll(120, Orientation::Vertical, None);
        assert!(received.try_recv().is_err());
        let menu = tray.menu();
        let ksni::MenuItem::Standard(item) = &menu[2] else {
            panic!("missing countdown")
        };
        assert_eq!(item.label, "Keep awake: 2 min remaining");
        assert!(!item.enabled);
        tray.scroll(-120, Orientation::Vertical, None);
        assert!(matches!(received.recv().await, Some(Request::Automatic)));
        tray.pending = false;
        tray.status = None;
        tray.scroll(120, Orientation::Vertical, None);
        assert!(received.try_recv().is_err());
    }
    #[test]
    fn icons_have_native_sizes_and_antialiased_edges() {
        for (disabled, unavailable) in [(false, false), (true, false), (false, true)] {
            let icons = icons(disabled, unavailable);
            assert_eq!(
                icons.iter().map(|i| i.width).collect::<Vec<_>>(),
                [16, 22, 24, 32, 48]
            );
            for icon in icons {
                assert_eq!(icon.width, icon.height);
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
                assert!(
                    icon.data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[0] > 0 && p[0] < 255)
                );
            }
        }
    }
    #[test]
    fn tooltip_has_one_heading_and_keeps_additional_reasons_and_warnings() {
        let (mut tray, _) = indicator();
        assert_eq!(tray.tool_tip().title, "Vigil — Automatic");
        assert!(tray.tool_tip().description.is_empty());
        let status = tray.status.as_mut().unwrap();
        status.caffeine = Some(vigil_core::CaffeineStatus {
            remaining_seconds: Some(1800),
        });
        status.inhibitors.push(vigil_core::Inhibitor {
            id: "caffeine".into(),
            reason: "Keep awake".into(),
            scope: vigil_core::ACTIONS.to_vec(),
        });
        assert_eq!(tray.tool_tip().title, "Vigil — Keep awake — 30 min");
        assert!(tray.tool_tip().description.is_empty());
        let status = tray.status.as_mut().unwrap();
        status.inhibitors.push(vigil_core::Inhibitor {
            id: "audio".into(),
            reason: "Music <&>".into(),
            scope: vigil_core::ACTIONS.to_vec(),
        });
        status
            .health
            .insert("mpris".into(), "Unavailable <&>".into());
        assert_eq!(
            tray.tool_tip().description,
            "Music &lt;&amp;&gt;\nmpris: Unavailable &lt;&amp;&gt;"
        );
    }
    #[test]
    fn application_pause_is_visible_without_enabling_caffeine() {
        let (mut tray, mut received) = indicator();
        tray.status
            .as_mut()
            .unwrap()
            .inhibitors
            .push(vigil_core::Inhibitor {
                id: "audio".into(),
                reason: "Music".into(),
                scope: vigil_core::ACTIONS.to_vec(),
            });
        assert_eq!(tray.label(), "Vigil — Paused: Music");
        assert_eq!(tray.icon_pixmap()[0].data, icons(true, false)[0].data);
        assert!(tray.tool_tip().description.is_empty());
        let menu = tray.menu();
        let ksni::MenuItem::Checkmark(item) = &menu[0] else {
            panic!("missing Keep awake")
        };
        assert!(!item.checked);
        tray.status = None;
        tray.activate(0, 0, None);
        assert!(received.try_recv().is_err());
        assert!(!tray.available());
        assert_eq!(tray.label(), "Vigil — Unavailable");
    }
}
