//! StatusNotifierItem client. The daemon owns every timer and policy decision.
use ksni::{TrayMethods, menu::StandardItem};
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc;
use vigil_core::{ACTIONS, Action, Request, Status, markup};

fn label(s: &Status) -> String {
    if let Some(pause) = &s.pause {
        pause.remaining_seconds.map_or_else(
            || "Paused manually".into(),
            |n| format!("Paused manually ({} min remaining)", n.div_ceil(60)),
        )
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
fn inhibition_details(s: &Status) -> Vec<String> {
    let mut lines = Vec::new();
    for inhibitor in &s.inhibitors {
        if matches!(inhibitor.id.as_str(), "manual-pause" | "caffeine")
            || inhibitor.scope.is_empty()
        {
            continue;
        }
        let actions = if ACTIONS
            .iter()
            .all(|action| inhibitor.scope.contains(action))
        {
            "Idle actions".into()
        } else {
            inhibitor
                .scope
                .iter()
                .map(|action| match action {
                    Action::Display => "Screen off",
                    Action::Lock => "Lock",
                    Action::Suspend => "Suspend",
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let reason = format!("{actions} inhibited — {}", inhibitor.reason);
        if !lines.contains(&reason) {
            lines.push(reason);
        }
    }
    lines
}
fn tooltip_details(s: &Status) -> String {
    let mut lines = inhibition_details(s);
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
    fn is_paused(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.pause.is_some())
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
        if self.status.is_some() && !self.pending {
            match self.commands.try_send(Request::Toggle) {
                Ok(()) => self.pending = true,
                Err(_) => self.error = Some("Tray command queue unavailable".into()),
            }
        }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        icons(self.is_paused(), self.status.is_none())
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
        let details = self
            .status
            .as_ref()
            .map(inhibition_details)
            .unwrap_or_default();
        std::iter::once(self.label())
            .chain(details)
            .map(|label| {
                StandardItem {
                    // DBusMenu reserves underscores for keyboard mnemonics.
                    label: label.replace('_', "__"),
                    enabled: false,
                    ..Default::default()
                }
                .into()
            })
            .collect()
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
                (
                    64,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-64.argb")).as_slice(),
                ),
                (
                    96,
                    include_bytes!(concat!("../../../assets/tray/", $name, "-96.argb")).as_slice(),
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
        let toggled = matches!(command, Request::Toggle);
        let response = crate::request(&path, command).await;
        handle
            .update(move |tray| {
                if toggled {
                    tray.pending = false;
                }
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
            pause: None,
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
    #[test]
    fn left_click_queues_one_toggle_without_changing_displayed_mode() {
        let (mut tray, mut received) = indicator();
        tray.activate(0, 0, None);
        tray.activate(0, 0, None);
        assert!(matches!(received.try_recv(), Ok(Request::Toggle)));
        assert!(received.try_recv().is_err());
        assert_eq!(tray.label(), "Vigil — Automatic");

        tray.pending = false;
        tray.status = None;
        tray.activate(0, 0, None);
        assert!(received.try_recv().is_err());
        assert_eq!(tray.label(), "Vigil — Unavailable");
    }

    #[test]
    fn menu_only_contains_read_only_status_rows() {
        let (mut tray, mut received) = indicator();
        let menu_labels = |tray: &mut Indicator| {
            tray.menu()
                .into_iter()
                .map(|item| {
                    let ksni::MenuItem::Standard(item) = item else {
                        panic!("expected a status row");
                    };
                    assert!(!item.enabled);
                    (item.activate)(tray, None);
                    item.label
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(menu_labels(&mut tray), ["Vigil — Automatic"]);

        let status = tray.status.as_mut().unwrap();
        status.inhibitors.push(vigil_core::Inhibitor {
            id: "media:spotify".into(),
            reason: "Spotify".into(),
            scope: vec![Action::Suspend],
        });
        assert_eq!(
            menu_labels(&mut tray),
            ["Vigil — Automatic", "Suspend inhibited — Spotify"]
        );

        tray.status.as_mut().unwrap().pause = Some(vigil_core::PauseStatus {
            remaining_seconds: Some(61),
        });
        assert_eq!(
            menu_labels(&mut tray),
            [
                "Vigil — Paused manually (2 min remaining)",
                "Suspend inhibited — Spotify"
            ]
        );
        tray.scroll(120, ksni::Orientation::Vertical, None);
        tray.scroll(-120, ksni::Orientation::Vertical, None);
        tray.status = None;
        assert_eq!(menu_labels(&mut tray), ["Vigil — Unavailable"]);
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn icons_have_native_sizes_and_antialiased_edges() {
        for (disabled, unavailable) in [(false, false), (true, false), (false, true)] {
            let icons = icons(disabled, unavailable);
            assert_eq!(
                icons.iter().map(|i| i.width).collect::<Vec<_>>(),
                [16, 22, 24, 32, 48, 64, 96]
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
        status.pause = Some(vigil_core::PauseStatus {
            remaining_seconds: Some(1800),
        });
        status.inhibitors.push(vigil_core::Inhibitor {
            id: "manual-pause".into(),
            reason: "Manual pause".into(),
            scope: vigil_core::ACTIONS.to_vec(),
        });
        assert_eq!(
            tray.tool_tip().title,
            "Vigil — Paused manually (30 min remaining)"
        );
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
            "Idle actions inhibited — Music &lt;&amp;&gt;\nmpris: Unavailable &lt;&amp;&gt;"
        );
    }
}
