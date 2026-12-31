use crate::Event;
use futures_util::StreamExt;
use std::time::Duration;
use tokio::{
    sync::{mpsc::UnboundedSender, watch},
    time::sleep,
};
use vigil_core::{Config, PowerSource};
use zbus::{Connection, Proxy, connection::Builder};

const UPOWER: &str = "org.freedesktop.UPower";
const PATH: &str = "/org/freedesktop/UPower";

pub fn start(tx: UnboundedSender<Event>, mut config: watch::Receiver<(u64, Config)>) {
    tokio::spawn(async move {
        loop {
            let (revision, enabled) = {
                let config = config.borrow_and_update();
                (config.0, config.1.has_power_overrides())
            };
            if !enabled {
                if config.changed().await.is_err() {
                    return;
                }
                continue;
            }

            let observe = async {
                while let Err(error) = monitor(&tx, revision).await {
                    if tx.send(Event::Power(revision, Err(error))).is_err() {
                        return;
                    }
                    sleep(Duration::from_secs(2)).await;
                }
            };
            tokio::select! {
                _ = observe => return,
                changed = config.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }
    });
}

async fn monitor(tx: &UnboundedSender<Event>, revision: u64) -> Result<(), String> {
    let bus = Builder::system()
        .method_timeout(Duration::from_secs(3))
        .build()
        .await
        .map_err(|e| e.to_string())?;
    monitor_on_bus(tx, revision, &bus).await
}

async fn monitor_on_bus(
    tx: &UnboundedSender<Event>,
    revision: u64,
    bus: &Connection,
) -> Result<(), String> {
    let proxy = Proxy::new(bus, UPOWER, PATH, UPOWER)
        .await
        .map_err(|e| e.to_string())?;
    let mut owner = proxy
        .receive_owner_changed()
        .await
        .map_err(|e| e.to_string())?;
    let mut changes = proxy.receive_property_changed::<bool>("OnBattery").await;
    let mut on_battery = proxy
        .get_property::<bool>("OnBattery")
        .await
        .map_err(|e| format!("read UPower OnBattery: {e}"))?;

    let mut last_source = None;
    loop {
        let source = if on_battery {
            PowerSource::Battery
        } else {
            PowerSource::Ac
        };
        if last_source != Some(source) {
            if tx.send(Event::Power(revision, Ok(source))).is_err() {
                return Ok(());
            }
            last_source = Some(source);
        }
        tokio::select! {
            biased;
            _ = owner.next() => return Err("UPower owner changed or disconnected".into()),
            change = changes.next() => {
                on_battery = change
                    .ok_or("UPower property stream ended")?
                    .get()
                    .await
                    .map_err(|e| format!("read UPower OnBattery: {e}"))?;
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
        time::timeout,
    };

    struct Power(bool);

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl Power {
        #[zbus(property)]
        fn on_battery(&self) -> bool {
            self.0
        }
    }

    #[tokio::test]
    #[ignore = "requires dbus-daemon and permission to create a private bus socket"]
    async fn power_monitor_reports_snapshot_changes_and_service_loss() {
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
            .name(UPOWER)
            .serve_at(PATH, Power(false))
            .build()
            .await
            .unwrap();
        let client = Builder::address(address).build().await.unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let observer = tokio::spawn(async move { monitor_on_bus(&tx, 9, &client).await });
        let wait = Duration::from_secs(3);
        assert!(matches!(
            timeout(wait, rx.recv()).await.unwrap(),
            Some(Event::Power(9, Ok(PowerSource::Ac)))
        ));

        let power = service
            .object_server()
            .interface::<_, Power>(PATH)
            .await
            .unwrap();
        power.get_mut().await.0 = true;
        power
            .get()
            .await
            .on_battery_changed(power.signal_emitter())
            .await
            .unwrap();
        assert!(matches!(
            timeout(wait, rx.recv()).await.unwrap(),
            Some(Event::Power(9, Ok(PowerSource::Battery)))
        ));

        service.release_name(UPOWER).await.unwrap();
        let error = timeout(wait, observer).await.unwrap().unwrap().unwrap_err();
        assert!(error.contains("UPower owner changed"));
    }
}
