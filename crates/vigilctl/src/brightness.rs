use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

enum Device<'a> {
    Backlight(&'a str),
    Ddc(&'a str),
}

impl Device<'_> {
    async fn levels(&self) -> Result<(u32, u32), String> {
        match self {
            Self::Backlight(name) => {
                let path = PathBuf::from("/sys/class/backlight").join(name);
                let read = |file| {
                    let path = path.join(file);
                    fs::read_to_string(&path)
                        .map_err(|e| format!("{}: {e}", path.display()))?
                        .trim()
                        .parse::<u32>()
                        .map_err(|e| format!("{}: {e}", path.display()))
                };
                Ok((read("brightness")?, read("max_brightness")?))
            }
            Self::Ddc(serial) => {
                let output =
                    backend("ddcutil", &["--sn", serial, "--terse", "getvcp", "10"]).await?;
                let output = String::from_utf8(output).map_err(|e| e.to_string())?;
                ddc_levels(&output)
            }
        }
    }

    async fn set(&self, value: u32) -> Result<(), String> {
        let value = value.to_string();
        match self {
            Self::Backlight(name) => {
                backend(
                    "brightnessctl",
                    &["-c", "backlight", "-d", name, "set", &value],
                )
                .await?;
            }
            Self::Ddc(serial) => {
                backend("ddcutil", &["--sn", serial, "setvcp", "10", &value]).await?;
            }
        }
        Ok(())
    }
}

fn ddc_levels(text: &str) -> Result<(u32, u32), String> {
    let mut tokens = text.split_whitespace();
    if tokens.next() == Some("VCP")
        && tokens.next() == Some("10")
        && tokens.next() == Some("C")
        && let (Some(current), Some(maximum), None) = (tokens.next(), tokens.next(), tokens.next())
        && let (Ok(current), Ok(maximum)) = (current.parse(), maximum.parse())
    {
        return Ok((current, maximum));
    }
    Err("ddcutil did not report a continuous brightness level".into())
}

async fn backend(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    timeout(Duration::from_secs(2), async {
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or("brightness command output unavailable")?
            .take(4097)
            .read_to_end(&mut output)
            .await
            .map_err(|e| format!("{program}: {e}"))?;
        if output.len() > 4096 {
            return Err(format!("{program}: too much output"));
        }
        let status = child.wait().await.map_err(|e| format!("{program}: {e}"))?;
        if !status.success() {
            return Err(format!("{program}: {status}"));
        }
        Ok(output)
    })
    .await
    .map_err(|_| format!("{program}: brightness command timed out"))?
}

fn state_dir() -> Result<PathBuf, String> {
    let path =
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?);
    if !path.is_absolute() {
        return Err("XDG_RUNTIME_DIR must be an absolute path".into());
    }
    let path = path.join("vigil");
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let metadata = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("Vigil's runtime directory must be private".into());
    }
    Ok(path)
}

fn owned(snapshot: [u32; 3], levels: (u32, u32)) -> bool {
    let [original, applied, maximum] = snapshot;
    applied < original && original <= maximum && levels == (applied, maximum)
}

pub async fn run(args: &[String]) -> Result<(), String> {
    let (kind, name, percent) = match args {
        [mode, kind, name, value] if mode == "dim" => {
            let percent = value
                .parse::<u32>()
                .ok()
                .filter(|value| (1..=100).contains(value))
                .ok_or("brightness percentage must be between 1 and 100")?;
            (kind, name, Some(percent))
        }
        [mode, kind, name] if mode == "restore" => (kind, name, None),
        _ => return Err("use brightness dim backlight|ddc DEVICE PERCENT or brightness restore backlight|ddc DEVICE".into()),
    };
    if name.is_empty()
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("brightness device must be a backlight name or DDC serial".into());
    }
    let device = match kind.as_str() {
        "backlight" => Device::Backlight(name),
        "ddc" => Device::Ddc(name),
        _ => return Err("brightness backend must be backlight or ddc".into()),
    };
    let path = state_dir()?.join(format!("brightness-{kind}-{name}.json"));
    let lock_path = path.with_file_name(format!("brightness-{kind}-{name}.lock"));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    lock.try_lock()
        .map_err(|e| format!("brightness state lock: {e}"))?;
    let snapshot = match fs::read(&path) {
        Ok(bytes) => Some(
            serde_json::from_slice::<[u32; 3]>(&bytes)
                .map_err(|e| format!("brightness state: {e}"))?,
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("brightness state: {e}")),
    };
    if percent.is_none() && snapshot.is_none() {
        return Ok(());
    }
    let levels = device.levels().await?;
    let (current, maximum) = levels;
    if maximum == 0 || current > maximum {
        return Err("brightness backend reported an invalid level".into());
    }
    if let Some(percent) = percent {
        if snapshot.is_some_and(|snapshot| owned(snapshot, levels)) {
            return Ok(());
        }
        let dimmed = (u64::from(maximum) * u64::from(percent) / 100).max(1) as u32;
        if current > dimmed {
            // Save before issuing the write so a failed or interrupted run can still be undone.
            let temporary = path.with_file_name(format!("brightness-{kind}-{name}.new"));
            match fs::remove_file(&temporary) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(format!("brightness state: {e}")),
            }
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temporary)
                .map_err(|e| format!("brightness state: {e}"))?;
            file.write_all(format!("[{current},{dimmed},{maximum}]").as_bytes())
                .and_then(|_| fs::rename(&temporary, &path))
                .map_err(|e| format!("brightness state: {e}"))?;
            return device.set(dimmed).await;
        }
    } else if let Some(snapshot) = snapshot
        && owned(snapshot, levels)
    {
        device.set(snapshot[0]).await?;
    }
    if snapshot.is_some() {
        fs::remove_file(&path).map_err(|e| format!("brightness state: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_restores_brightness_it_still_owns() {
        assert!(owned([85, 20, 100], (20, 100)));
        assert!(!owned([85, 20, 100], (42, 100)));
        assert!(!owned([85, 20, 100], (20, 200)));
        assert!(!owned([105, 20, 100], (20, 100)));
    }

    #[test]
    fn reads_continuous_ddc_brightness() {
        assert_eq!(ddc_levels("VCP 10 C 85 100\n"), Ok((85, 100)));
        assert!(ddc_levels("VCP 10 SNC x14").is_err());
    }
}
