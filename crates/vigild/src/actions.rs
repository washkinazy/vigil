use rustix::process::{Pid, Signal, kill_process_group};
use std::{ffi::OsStr, process::Stdio, time::Duration};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt},
    process::Command,
    time::{Instant, sleep, timeout},
};
use vigil_core::{Commands, Locker};

async fn read_output(stream: impl AsyncRead + Unpin) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 65_536;
    let mut bytes = Vec::new();
    stream
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("subprocess output exceeds 64 KiB".into());
    }
    Ok(bytes)
}

async fn read_diagnostics(mut stream: impl AsyncRead + Unpin) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    (&mut stream)
        .take(65_536)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    if io::copy(&mut stream, &mut io::sink())
        .await
        .map_err(|e| e.to_string())?
        > 0
    {
        bytes.extend_from_slice(b" [stderr truncated]");
    }
    Ok(bytes)
}

enum Mode {
    Capture,
    Action,
    Step,
}

struct KillGroup(Option<Pid>);

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

async fn command(argv: &[impl AsRef<OsStr>], seconds: u64, mode: Mode) -> Result<Vec<u8>, String> {
    let (exe, args) = argv.split_first().ok_or("empty command")?;
    let exe = exe.as_ref();
    let name = exe.to_string_lossy();
    let stdout = if matches!(mode, Mode::Capture) {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let (status, stdout, stderr) = timeout(Duration::from_secs(seconds), async {
        let mut command = Command::new(exe);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if matches!(mode, Mode::Step) {
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        if matches!(mode, Mode::Step) {
            let pid = child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .and_then(Pid::from_raw)
                .ok_or("step process group unavailable")?;
            let mut group = KillGroup(Some(pid));
            // Keep the leader unreaped while the diagnostics pipe is open so
            // the process-group ID cannot be reused while the guard is armed.
            let stderr = child.stderr.take().ok_or("stderr unavailable")?;
            let stderr = read_diagnostics(stderr).await?;
            let status = child.wait().await.map_err(|e| e.to_string())?;
            group.0 = None;
            return Ok((status, Vec::new(), stderr));
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take().ok_or("stderr unavailable")?;
        tokio::try_join!(
            async { child.wait().await.map_err(|e| e.to_string()) },
            async {
                match stdout {
                    Some(stdout) => read_output(stdout).await,
                    None => Ok(Vec::new()),
                }
            },
            read_diagnostics(stderr),
        )
    })
    .await
    .map_err(|_| format!("{name}: timed out"))?
    .map_err(|e| format!("{name}: {e}"))?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("{name}: {status}")
        } else {
            format!("{name}: {status}: {detail}")
        });
    }
    Ok(stdout)
}

pub async fn execute(argv: &[impl AsRef<OsStr>], seconds: u64) -> Result<(), String> {
    command(argv, seconds, Mode::Action).await.map(|_| ())
}

pub async fn execute_step(argv: &[impl AsRef<OsStr>], seconds: u64) -> Result<(), String> {
    command(argv, seconds, Mode::Step).await.map(|_| ())
}

async fn run(args: &[&str], seconds: u64) -> Result<String, String> {
    String::from_utf8(command(args, seconds, Mode::Capture).await?).map_err(|e| e.to_string())
}

pub async fn lock(c: &Commands, limit: u64) -> Result<(), String> {
    let unit = match &c.locker {
        Some(Locker::Command(argv)) => return execute(argv, limit).await,
        Some(Locker::NotifyUnit(unit)) => unit.as_str(),
        None => {
            return Err("no locker configured; set `locker` or `lock-unit` in `general`".into());
        }
    };

    let kind = run(
        &[
            "systemctl",
            "--user",
            "show",
            "--property=Type",
            "--value",
            unit,
        ],
        2,
    )
    .await?;
    if kind.trim() != "notify" {
        return Err("locker must use Type=notify to confirm lock completion".into());
    }
    execute(&["systemctl", "--user", "start", "--no-block", unit], 2).await?;
    let deadline = Instant::now() + Duration::from_secs(limit);
    loop {
        let state = run(
            &[
                "systemctl",
                "--user",
                "show",
                "--property=ActiveState",
                "--value",
                unit,
            ],
            2,
        )
        .await?;
        if state.trim() == "active" {
            return Ok(());
        }
        if state.trim() == "failed" || Instant::now() >= deadline {
            return Err(format!(
                "locker did not confirm readiness (state {})",
                state.trim()
            ));
        }
        sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt};

    #[tokio::test]
    async fn custom_locker_reports_success_failure_and_timeout() {
        for (argv, expected_error) in [
            (vec!["true"], None),
            (vec!["false"], Some("exit status: 1")),
            (vec!["sleep", "5"], Some("timed out")),
        ] {
            let commands = Commands {
                locker: Some(Locker::Command(
                    argv.into_iter().map(String::from).collect(),
                )),
                ..Commands::default()
            };
            let result = lock(&commands, 1).await;
            match expected_error {
                Some(detail) => assert!(result.unwrap_err().contains(detail)),
                None => assert!(result.is_ok()),
            }
        }
    }
    #[tokio::test]
    async fn lock_fails_without_an_explicit_locker() {
        let error = lock(&Commands::default(), 1).await.unwrap_err();
        assert!(error.contains("no locker configured"));
    }
    #[tokio::test]
    async fn subprocess_failure_and_timeout() {
        assert_eq!(
            run(&["false"], 1).await.unwrap_err(),
            "false: exit status: 1"
        );
        let error = run(&["sh", "-c", "printf 'failure detail\\n' >&2; exit 7"], 1)
            .await
            .unwrap_err();
        assert_eq!(error, "sh: exit status: 7: failure detail");
        let error = run(&["head", "-c", "65537", "/dev/zero"], 1)
            .await
            .unwrap_err();
        assert_eq!(error, "head: subprocess output exceeds 64 KiB");
        execute(&["head", "-c", "65537", "/dev/zero"], 1)
            .await
            .unwrap();
        execute(&["sh", "-c", "head -c 65537 /dev/zero >&2"], 1)
            .await
            .unwrap();
        assert!(
            run(&["sleep", "5"], 1)
                .await
                .unwrap_err()
                .contains("timed out")
        );
    }

    #[tokio::test]
    async fn aborting_step_kills_its_foreground_process_group() {
        let dir = std::env::temp_dir().join(format!("vigil-step-group-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let worker = tokio::spawn({
            let dir = dir.clone();
            async move {
                let script = r#"
                    (
                        printf ready > "$1/ready"
                        attempts=0
                        until [ -f "$1/release" ]; do
                            attempts=$((attempts + 1))
                            [ "$attempts" -lt 100 ] || exit 1
                            sleep 0.02
                        done
                        printf late > "$1/late"
                    ) &
                    wait
                "#;
                execute_step(
                    &[
                        OsStr::new("sh"),
                        OsStr::new("-c"),
                        OsStr::new(script),
                        OsStr::new("fixture"),
                        dir.as_os_str(),
                    ],
                    5,
                )
                .await
            }
        });
        let started = timeout(Duration::from_secs(3), async {
            while !dir.join("ready").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        worker.abort();
        let cancelled = worker.await.unwrap_err().is_cancelled();
        // A surviving descendant can now continue and leave evidence behind.
        fs::write(dir.join("release"), b"").unwrap();
        sleep(Duration::from_millis(200)).await;
        let late = dir.join("late").exists();
        fs::remove_dir_all(dir).unwrap();
        started.unwrap();
        assert!(cancelled);
        assert!(!late);
    }
}
