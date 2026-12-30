use std::{ffi::OsStr, process::Stdio, time::Duration};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt},
    process::Command,
    time::{Instant, sleep, timeout},
};
use vigil_core::Commands;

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

async fn command(
    argv: &[impl AsRef<OsStr>],
    seconds: u64,
    capture_stdout: bool,
) -> Result<Vec<u8>, String> {
    let (exe, args) = argv.split_first().ok_or("empty command")?;
    let exe = exe.as_ref();
    let name = exe.to_string_lossy();
    let stdout = if capture_stdout {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let (status, stdout, stderr) = timeout(Duration::from_secs(seconds), async {
        let mut child = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| e.to_string())?;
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
    command(argv, seconds, false).await.map(|_| ())
}

async fn run(args: &[&str], seconds: u64) -> Result<String, String> {
    String::from_utf8(command(args, seconds, true).await?).map_err(|e| e.to_string())
}

pub async fn lock(c: &Commands, limit: u64) -> Result<(), String> {
    if let Some(argv) = &c.lock_command {
        return execute(argv, limit).await;
    }

    let kind = run(
        &[
            "systemctl",
            "--user",
            "show",
            "--property=Type",
            "--value",
            &c.lock_unit,
        ],
        2,
    )
    .await?;
    if kind.trim() != "notify" {
        return Err("locker must use Type=notify to confirm lock completion".into());
    }
    execute(
        &["systemctl", "--user", "start", "--no-block", &c.lock_unit],
        2,
    )
    .await?;
    let deadline = Instant::now() + Duration::from_secs(limit);
    loop {
        let state = run(
            &[
                "systemctl",
                "--user",
                "show",
                "--property=ActiveState",
                "--value",
                &c.lock_unit,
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

    #[tokio::test]
    async fn custom_locker_reports_success_failure_and_timeout() {
        for (argv, expected_error) in [
            (vec!["true"], None),
            (vec!["false"], Some("exit status: 1")),
            (vec!["sleep", "5"], Some("timed out")),
        ] {
            let commands = Commands {
                lock_command: Some(argv.into_iter().map(String::from).collect()),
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
}
