mod brightness;
mod tray;
mod watcher;
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};
use vigil_core::{Request, Response, duration};
async fn request(path: &PathBuf, r: Request) -> Result<Response, String> {
    timeout(Duration::from_secs(95), async {
        let mut stream = UnixStream::connect(path)
            .await
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut data = serde_json::to_vec(&r).map_err(|e| e.to_string())?;
        data.push(b'\n');
        stream.write_all(&data).await.map_err(|e| e.to_string())?;
        let mut line = String::new();
        BufReader::new(stream.take(1_048_576))
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if !line.ends_with('\n') {
            return Err("incomplete or oversized Vigil response".into());
        }
        let response: Response = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if !response.ok {
            return Err(response.message);
        }
        Ok(response)
    })
    .await
    .map_err(|_| "Vigil did not respond within 95 seconds".to_string())?
}

fn terminal_label(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            escaped.extend(ch.escape_default());
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

#[tokio::main]
async fn main() {
    if let Err(e) = start().await {
        eprintln!("vigilctl: {}", terminal_label(&e));
        std::process::exit(1);
    }
}
async fn start() -> Result<(), String> {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut socket = None;
    if args.first().is_some_and(|s| s == "--socket") {
        if args.len() < 3 {
            return Err("--socket requires PATH and command".into());
        }
        socket = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    if args == ["--help"] || args == ["-h"] {
        println!(
            "\
vigilctl [--socket PATH] COMMAND
vigilctl --help | --version

status [--json]
explain display|lock|suspend
tray
pause [DURATION]
automatic
toggle
reload
lock
suspend
wake
brightness dim backlight|ddc DEVICE PERCENT
brightness restore backlight|ddc DEVICE

See man vigilctl for details."
        );
        return Ok(());
    }
    if args == ["--version"] {
        println!("vigilctl {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let cmd = args
        .first()
        .map(String::as_str)
        .ok_or("a command is required; see --help")?;
    if cmd == "brightness" {
        return brightness::run(&args[1..]).await;
    }
    let socket_path = || match socket {
        Some(path) => Ok(path),
        None => std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .map(|path| path.join("vigil/control.sock"))
            .ok_or("XDG_RUNTIME_DIR is required"),
    };
    if args == ["tray"] {
        return tray::run(socket_path()?).await;
    }
    let request_kind = match cmd {
        "status" if args.len() == 1 || args.len() == 2 && args[1] == "--json" => Request::Status,
        "explain" if args.len() == 2 => Request::Explain {
            action: match args[1].as_str() {
                "display" => vigil_core::Action::Display,
                "lock" => vigil_core::Action::Lock,
                "suspend" => vigil_core::Action::Suspend,
                _ => return Err("explain requires display, lock, or suspend".into()),
            },
        },
        "automatic" if args.len() == 1 => Request::Automatic,
        "lock" if args.len() == 1 => Request::Lock,
        "suspend" if args.len() == 1 => Request::Suspend,
        "wake" if args.len() == 1 => Request::Wake,
        "toggle" if args.len() == 1 => Request::Toggle,
        "reload" if args.len() == 1 => Request::Reload,
        "pause" | "keep-awake" if args.len() <= 2 => Request::Pause {
            seconds: args.get(1).map(|s| duration(s)).transpose()?,
        },
        _ => return Err("unsupported command or arguments; see --help".into()),
    };
    let response = request(&socket_path()?, request_kind).await?;
    if cmd == "status" {
        let s = response.status.ok_or("missing status")?;
        if args.len() == 2 {
            println!(
                "{}",
                serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "Vigil{} — idle {}s",
                if s.dry_run { " (dry-run)" } else { "" },
                s.idle_seconds
            );
            for i in &s.inhibitors {
                println!(
                    "  {}: {} [{:?}]",
                    terminal_label(&i.id),
                    terminal_label(&i.reason),
                    i.scope
                );
            }
            if let Some(pause) = &s.pause {
                println!(
                    "  Idle pause: {}",
                    pause.remaining_seconds.map_or_else(
                        || "until resumed or the daemon restarts".into(),
                        |n| format!("{n}s remaining")
                    )
                );
            }
            for t in &s.timers {
                println!(
                    "  {:?}: enabled={} inhibited={} completed={} remaining={}s",
                    t.action, t.enabled, t.blocked, t.completed, t.remaining_seconds
                );
            }
            for step in &s.steps {
                println!(
                    "  Step {}: {:?} inhibited={} remaining={}s",
                    terminal_label(&step.name),
                    step.state,
                    step.blocked,
                    step.remaining_seconds
                );
            }
            for (k, v) in s.health {
                println!("  Warning: {}: {}", terminal_label(&k), terminal_label(&v));
            }
        }
    } else if cmd == "explain" {
        for line in response.message.split('\n') {
            println!("{}", terminal_label(line));
        }
    } else {
        println!("{}", terminal_label(&response.message));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_accepts_both_socket_spellings_and_sends_the_compatible_command() {
        let pause = Request::Pause { seconds: Some(30) };
        let wire = serde_json::to_value(&pause).unwrap();
        assert_eq!(wire["command"], "keep-awake");
        for command in ["keep-awake", "pause"] {
            let data = serde_json::json!({ "command": command, "seconds": 30 });
            assert!(matches!(
                serde_json::from_value(data),
                Ok(Request::Pause { seconds: Some(30) })
            ));
        }
    }

    #[test]
    fn terminal_output_preserves_names_and_escapes_controls() {
        assert_eq!(
            terminal_label("Música\x1b]0;title\x07\n"),
            "Música\\u{1b}]0;title\\u{7}\\n"
        );
    }
}
