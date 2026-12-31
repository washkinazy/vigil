use crate::{Event, actions};
use futures_util::StreamExt;
use std::time::Duration;
use tokio::{
    sync::{mpsc::UnboundedSender, watch},
    time::{sleep, timeout},
};
use vigil_core::{ACTIONS, Commands, Config, Inhibitor};
use zbus::{Connection, OwnedFd, OwnedObjectPath, OwnedVariant, Proxy};

async fn manager(c: &Connection) -> Result<Proxy<'_>, String> {
    Proxy::new(
        c,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    .map_err(|e| e.to_string())
}
pub async fn inhibitors(c: &Connection) -> Result<Vec<Inhibitor>, String> {
    let m = manager(c).await?;
    let list: Vec<(String, String, String, String, u32, u32)> = m
        .call("ListInhibitors", &())
        .await
        .map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .filter(|(what, _, _, mode, _, _)| {
            what.split(':').any(|w| w == "idle") && mode.starts_with("block")
        })
        .map(|(_, who, why, _, uid, pid)| Inhibitor {
            id: format!("logind:{uid}:{pid}:{who}"),
            reason: format!("{who}: {why}"),
            scope: ACTIONS.to_vec(),
        })
        .collect())
}
async fn delay(m: &Proxy<'_>) -> Result<OwnedFd, String> {
    m.call(
        "Inhibit",
        &("sleep", "Vigil", "Lock session before sleep", "delay"),
    )
    .await
    .map_err(|e| e.to_string())
}

async fn lock_before_sleep(tx: &UnboundedSender<Event>, commands: &Commands, budget: Duration) {
    let result = timeout(
        budget,
        actions::lock(commands, commands.lock_timeout_seconds),
    )
    .await;
    let error = match result {
        Ok(result) => result.err(),
        Err(_) => Some(
            "external sleep lock deadline expired; logind cannot be delayed indefinitely".into(),
        ),
    };
    let _ = tx.send(Event::Health("sleep-lock".into(), error));
}
pub fn start(tx: UnboundedSender<Event>, config: watch::Receiver<(u64, Config)>, dry: bool) {
    tokio::spawn(async move {
        loop {
            let result = async {
                let bus = Connection::system().await.map_err(|e| e.to_string())?;
                monitor(&bus, &tx, &config, dry).await
            }
            .await;
            if let Err(e) = result {
                let _ = tx.send(Event::Health("logind".into(), Some(e)));
            }
            sleep(Duration::from_secs(2)).await;
        }
    });
}
async fn monitor(
    bus: &Connection,
    tx: &UnboundedSender<Event>,
    config: &watch::Receiver<(u64, Config)>,
    dry: bool,
) -> Result<(), String> {
    let m = manager(bus).await?;
    let mut owner = m.receive_owner_changed().await.map_err(|e| e.to_string())?;
    let path: OwnedObjectPath = m
        .call("GetSession", &("auto",))
        .await
        .map_err(|e| e.to_string())?;
    let session = Proxy::new(
        bus,
        "org.freedesktop.login1",
        path,
        "org.freedesktop.login1.Session",
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut sleeping = m
        .receive_signal("PrepareForSleep")
        .await
        .map_err(|e| e.to_string())?;
    let mut locking = session
        .receive_signal("Lock")
        .await
        .map_err(|e| e.to_string())?;
    let mut unlocking = session
        .receive_signal("Unlock")
        .await
        .map_err(|e| e.to_string())?;
    let max_us: u64 = m
        .get_property("InhibitDelayMaxUSec")
        .await
        .map_err(|e| e.to_string())?;
    let budget = Duration::from_micros(max_us.saturating_sub(500_000).max(100_000));
    let initial_delay = if dry {
        Ok(None)
    } else {
        delay(&m).await.map(Some)
    };
    // Subscribe first to catch transitions during setup. The property does not emit
    // changes, so use a fresh reply and skip signals already reflected in it.
    let snapshot = bus
        .call_method(
            Some(m.destination()),
            m.path(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(m.interface(), "PreparingForSleep"),
        )
        .await
        .map_err(|e| format!("read PreparingForSleep: {e}"))?;
    let preparing = snapshot
        .body()
        .deserialize::<OwnedVariant>()
        .and_then(bool::try_from)
        .map_err(|e| format!("decode PreparingForSleep: {e}"))?;
    let snapshot_position = snapshot.recv_position();
    let _ = tx.send(Event::SleepSnapshot(preparing));
    let mut fd = if preparing {
        // logind can reject a new delay inhibitor while sleep is in progress.
        initial_delay.unwrap_or_default()
    } else {
        initial_delay?
    };
    if preparing && fd.is_some() {
        let commands = config.borrow().1.commands.clone();
        lock_before_sleep(tx, &commands, budget).await;
        fd.take();
    }
    let _ = tx.send(Event::Health("logind".into(), None));
    loop {
        tokio::select! {
            _ = owner.next() => return Err("logind owner changed or owner signal stream ended".into()),
            event = sleeping.next() => {
                let message = event.ok_or("logind sleep signal stream ended")?;
                if message.recv_position() <= snapshot_position {
                    continue;
                }
                let (preparing,): (bool,) = message.body().deserialize().map_err(|e| e.to_string())?;
                let _ = tx.send(Event::Sleep(preparing));
                if preparing {
                    if !dry {
                        let commands = config.borrow().1.commands.clone();
                        lock_before_sleep(tx, &commands, budget).await;
                    }
                    fd.take();
                } else if !dry {
                    fd = Some(delay(&m).await?);
                }
            },
            event = locking.next() => {
                event.ok_or("logind lock signal stream ended")?;
                let _ = tx.send(Event::LockRequested);
            },
            event = unlocking.next() => {
                event.ok_or("logind unlock signal stream ended")?;
                let _ = tx.send(Event::Health(
                    "unlock".into(),
                    Some("Unlock requested externally; authenticate through the locker".into()),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::Command,
        sync::mpsc,
    };
    use zbus::connection::Builder;

    struct LoginManager;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl LoginManager {
        fn get_session(&self, _id: &str) -> OwnedObjectPath {
            "/org/freedesktop/login1/session/test".try_into().unwrap()
        }

        #[zbus(property, name = "InhibitDelayMaxUSec")]
        fn inhibit_delay_max_usec(&self) -> u64 {
            5_000_000
        }

        #[zbus(property(emits_changed_signal = "false"))]
        fn preparing_for_sleep(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    #[ignore = "requires dbus-daemon and permission to create a private bus socket"]
    async fn owner_reconnect_reports_awake_after_a_missed_resume() {
        const NAME: &str = "org.freedesktop.login1";
        const PATH: &str = "/org/freedesktop/login1";
        const INTERFACE: &str = "org.freedesktop.login1.Manager";
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .await
            .unwrap();
        let address = address.trim();
        let service = Builder::address(address)
            .name(NAME)
            .serve_at(PATH, LoginManager)
            .build()
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_config_tx, config) = watch::channel((0, Config::default()));
        let address = address.to_owned();
        let connect = || {
            let address = address.clone();
            let (tx, config) = (tx.clone(), config.clone());
            tokio::spawn(async move {
                let bus = Builder::address(address.as_str()).build().await.unwrap();
                monitor(&bus, &tx, &config, true).await
            })
        };
        let deadline = Duration::from_secs(3);
        let mut first = connect();
        let initial = tokio::select! {
            result = &mut first => panic!("monitor ended during setup: {result:?}"),
            event = timeout(deadline, rx.recv()) => event.unwrap(),
        };
        assert!(matches!(initial, Some(Event::SleepSnapshot(false))));
        assert!(matches!(
            timeout(deadline, rx.recv()).await.unwrap(),
            Some(Event::Health(_, None))
        ));
        service
            .emit_signal(None::<&str>, PATH, INTERFACE, "PrepareForSleep", &(true,))
            .await
            .unwrap();
        assert!(matches!(
            timeout(deadline, rx.recv()).await.unwrap(),
            Some(Event::Sleep(true))
        ));
        service.release_name(NAME).await.unwrap();
        let error = timeout(deadline, first)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.contains("logind owner changed"));

        service.request_name(NAME).await.unwrap();
        let second = connect();
        assert!(matches!(
            timeout(deadline, rx.recv()).await.unwrap(),
            Some(Event::SleepSnapshot(false))
        ));
        second.abort();
    }
}
