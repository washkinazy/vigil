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
        let mut missed_delay = false;
        loop {
            let result = async {
                let bus = Connection::system().await.map_err(|e| e.to_string())?;
                monitor(&bus, &tx, &config, dry, &mut missed_delay).await
            }
            .await;
            if let Err(e) = result {
                let _ = tx.send(Event::Health("logind".into(), Some(e)));
            }
            sleep(Duration::from_secs(2)).await;
        }
    });
}

fn miss_delay(tx: &UnboundedSender<Event>, missed_delay: &mut bool, reason: String) {
    *missed_delay = true;
    let _ = tx.send(Event::Health(
        "sleep-lock".into(),
        Some(format!(
            "Sleep preparation began without a delay inhibitor; the lock was not confirmed: {reason}"
        )),
    ));
}

fn recover_delay(tx: &UnboundedSender<Event>, missed_delay: &mut bool) {
    if std::mem::take(missed_delay) {
        let _ = tx.send(Event::Health("sleep-lock".into(), None));
    }
}

async fn monitor(
    bus: &Connection,
    tx: &UnboundedSender<Event>,
    config: &watch::Receiver<(u64, Config)>,
    dry: bool,
    missed_delay: &mut bool,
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
    let mut preparing = snapshot
        .body()
        .deserialize::<OwnedVariant>()
        .and_then(bool::try_from)
        .map_err(|e| format!("decode PreparingForSleep: {e}"))?;
    let snapshot_position = snapshot.recv_position();
    let _ = tx.send(Event::SleepSnapshot(preparing));
    let mut fd = match initial_delay {
        Ok(fd) => fd,
        // logind can reject a new delay inhibitor while sleep is in progress.
        Err(error) if preparing => {
            miss_delay(tx, missed_delay, error);
            None
        }
        Err(error) => return Err(error),
    };
    if fd.is_some() {
        if preparing {
            *missed_delay = false;
            let commands = config.borrow().1.commands.clone();
            lock_before_sleep(tx, &commands, budget).await;
            fd.take();
        } else {
            recover_delay(tx, missed_delay);
        }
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
                let (next,): (bool,) = message.body().deserialize().map_err(|e| e.to_string())?;
                if preparing == next {
                    continue;
                }
                preparing = next;
                let _ = tx.send(Event::Sleep(preparing));
                if dry {
                    continue;
                }
                if preparing && fd.is_some() {
                    *missed_delay = false;
                    let commands = config.borrow().1.commands.clone();
                    lock_before_sleep(tx, &commands, budget).await;
                    fd.take();
                } else if preparing && !*missed_delay {
                    miss_delay(tx, missed_delay, "the delay inhibitor was unavailable".into());
                } else if !preparing {
                    fd = Some(delay(&m).await?);
                    recover_delay(tx, missed_delay);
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
    use std::{
        fs::File,
        process::Stdio,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::{Child, Command},
        sync::mpsc,
        task::JoinHandle,
    };
    use vigil_core::Locker;
    use zbus::{connection::Builder, fdo};

    const NAME: &str = "org.freedesktop.login1";
    const PATH: &str = "/org/freedesktop/login1";
    const INTERFACE: &str = "org.freedesktop.login1.Manager";
    const DEADLINE: Duration = Duration::from_secs(3);

    struct LoginManager(Arc<AtomicBool>);

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl LoginManager {
        fn get_session(&self, _id: &str) -> OwnedObjectPath {
            "/org/freedesktop/login1/session/test".try_into().unwrap()
        }

        fn inhibit(&self, what: &str, _who: &str, _why: &str, mode: &str) -> fdo::Result<OwnedFd> {
            assert_eq!((what, mode), ("sleep", "delay"));
            if self.preparing_for_sleep() {
                return Err(fdo::Error::Failed("Sleep preparation in progress".into()));
            }
            let file = File::open("/dev/null").unwrap();
            Ok(OwnedFd::from(std::os::fd::OwnedFd::from(file)))
        }

        #[zbus(property, name = "InhibitDelayMaxUSec")]
        fn inhibit_delay_max_usec(&self) -> u64 {
            5_000_000
        }

        #[zbus(property(emits_changed_signal = "false"))]
        fn preparing_for_sleep(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct LoginFixture {
        _daemon: Child,
        address: String,
        service: Connection,
        preparing: Arc<AtomicBool>,
    }

    impl LoginFixture {
        async fn new(preparing: bool) -> Self {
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
            let address = address.trim().to_owned();
            let preparing = Arc::new(AtomicBool::new(preparing));
            let service = Builder::address(address.as_str())
                .name(NAME)
                .serve_at(PATH, LoginManager(preparing.clone()))
                .build()
                .await
                .unwrap();
            Self {
                _daemon: daemon,
                address,
                service,
                preparing,
            }
        }

        async fn prepare(&self, preparing: bool) {
            self.preparing.store(preparing, Ordering::SeqCst);
            self.service
                .emit_signal(
                    None::<&str>,
                    PATH,
                    INTERFACE,
                    "PrepareForSleep",
                    &(preparing,),
                )
                .await
                .unwrap();
        }

        fn connect(
            &self,
            tx: &UnboundedSender<Event>,
            dry: bool,
        ) -> JoinHandle<Result<(), String>> {
            let address = self.address.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let bus = Builder::address(address.as_str()).build().await.unwrap();
                let mut config = Config::default();
                config.commands.locker = Some(Locker::Command(vec!["/bin/true".into()]));
                let (_config_tx, config) = watch::channel((0, config));
                let mut missed_delay = false;
                monitor(&bus, &tx, &config, dry, &mut missed_delay).await
            })
        }
    }

    async fn observe(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
        timeout(DEADLINE, events.recv()).await.unwrap().unwrap()
    }

    #[tokio::test]
    #[ignore = "requires dbus-daemon and permission to create a private bus socket"]
    async fn owner_reconnect_reports_awake_after_a_missed_resume() {
        let fixture = LoginFixture::new(false).await;
        let (tx, mut events) = mpsc::unbounded_channel();
        let mut first = fixture.connect(&tx, true);
        let initial = tokio::select! {
            result = &mut first => panic!("monitor ended during setup: {result:?}"),
            event = observe(&mut events) => event,
        };
        assert!(matches!(initial, Event::SleepSnapshot(false)));
        assert!(matches!(
            observe(&mut events).await,
            Event::Health(name, None) if name == "logind"
        ));
        fixture.prepare(true).await;
        assert!(matches!(observe(&mut events).await, Event::Sleep(true)));
        fixture.service.release_name(NAME).await.unwrap();
        let error = timeout(DEADLINE, first)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.contains("logind owner changed"));

        fixture.preparing.store(false, Ordering::SeqCst);
        fixture.service.request_name(NAME).await.unwrap();
        let second = fixture.connect(&tx, true);
        assert!(matches!(
            observe(&mut events).await,
            Event::SleepSnapshot(false)
        ));
        second.abort();
    }

    #[tokio::test]
    #[ignore = "requires dbus-daemon and permission to create a private bus socket"]
    async fn reports_missed_sleep_preparation_and_recovers_delay_on_resume() {
        let fixture = LoginFixture::new(true).await;
        let (tx, mut events) = mpsc::unbounded_channel();
        let monitor = fixture.connect(&tx, false);
        assert!(matches!(
            observe(&mut events).await,
            Event::SleepSnapshot(true)
        ));
        assert!(matches!(
            observe(&mut events).await,
            Event::Health(name, Some(error))
                if name == "sleep-lock"
                    && error.contains("without a delay inhibitor")
                    && error.contains("Sleep preparation in progress")
        ));
        assert!(matches!(
            observe(&mut events).await,
            Event::Health(name, None) if name == "logind"
        ));

        fixture.prepare(false).await;
        assert!(matches!(observe(&mut events).await, Event::Sleep(false)));
        assert!(matches!(
            observe(&mut events).await,
            Event::Health(name, None) if name == "sleep-lock"
        ));

        fixture.prepare(true).await;
        assert!(matches!(observe(&mut events).await, Event::Sleep(true)));
        assert!(matches!(
            observe(&mut events).await,
            Event::Health(name, None) if name == "sleep-lock"
        ));
        monitor.abort();
    }
}
