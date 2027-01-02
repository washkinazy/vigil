mod actions;
mod display;
mod idle_hint;
mod logind;
mod observers;
mod power;
mod sensors;
mod wayland;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{ErrorKind, Read},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, timeout},
};
use vigil_core::{
    ACTIONS, Action, Config, IdlePause, Inhibitor, Policy, PowerSource, Request, Response, Status,
    StepPolicy, Timeouts, Timer,
};

const ACTION_COMMAND_TIMEOUT_SECS: u64 = 5;
// Leave a margin before vigil.service's 10-second TimeoutStopSec.
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(9);
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

pub enum Event {
    IdleHint(Option<bool>),
    InputIdle(bool),
    EffectiveIdle(bool),
    Health(String, Option<String>),
    Sleep(bool),
    SleepSnapshot(bool),
    LockRequested,
    Power(u64, Result<PowerSource, String>),
    Sensors(u64, Vec<Inhibitor>, BTreeMap<String, String>),
    Control(Request, oneshot::Sender<Response>),
}
struct Runtime {
    c: Config,
    config_file: ConfigFile,
    config_tx: watch::Sender<(u64, Config)>,
    revision: u64,
    dry: bool,
    policy: Policy,
    steps: StepPolicy,
    power_source: PowerSource,
    sensors: Vec<Inhibitor>,
    health: BTreeMap<String, String>,
    sensor_health: BTreeMap<String, String>,
    input_idle: bool,
    effective_idle: bool,
    sleeping: bool,
    blanked: bool,
    pause: IdlePause,
    inhibitors_observed_at: u64,
    pending: Option<Pending>,
    reload: Option<PendingReload>,
    cycle: u64,
    wake_retry_at: u64,
    wake_requested: bool,
    lock_requested: bool,
    last_action: Option<String>,
    idle_hint: Option<bool>,
    idle_hint_tx: watch::Sender<Option<bool>>,
}
impl Runtime {
    fn timeouts(&self) -> Timeouts {
        self.c.timeouts_for(self.power_source)
    }

    fn inhibitors(&self, now: u64) -> Vec<Inhibitor> {
        let mut list = self.sensors.clone();
        if self.input_idle && !self.effective_idle {
            list.push(Inhibitor {
                id: "compositor".into(),
                reason: "Application compositor idle inhibition".into(),
                scope: ACTIONS.to_vec(),
            });
        }
        if self.health.contains_key("wayland") || self.health.contains_key("sensors") {
            list.push(Inhibitor {
                id: "degraded:wayland".into(),
                reason: "Idle or activity observation unavailable".into(),
                scope: ACTIONS.to_vec(),
            });
        }
        if self.pause.status(now).is_some() {
            list.push(Inhibitor {
                id: "manual-pause".into(),
                reason: "Manual pause".into(),
                scope: ACTIONS.to_vec(),
            });
        }
        list
    }
    fn observe_inhibitors(&mut self, now: u64) {
        let inhibitors = self.inhibitors(now);
        let timeouts = self.timeouts();
        self.policy.observe_inhibitors(now, &timeouts, &inhibitors);
        let blocked = inhibitors
            .iter()
            .any(|inhibitor| inhibitor.scope.contains(&Action::Display));
        self.steps.observe_blocked(blocked, now);
        self.inhibitors_observed_at = now;
    }

    fn status(&self, now: u64) -> Status {
        // Report pause at the same observation as its effect on the timers.
        let observed_at = self.inhibitors_observed_at;
        let mut pause = self.pause.status(observed_at);
        if let Some(remaining) = pause.as_mut().and_then(|s| s.remaining_seconds.as_mut()) {
            *remaining = remaining.saturating_sub(now.saturating_sub(observed_at));
        }
        let mut health = self.health.clone();
        health.extend(self.sensor_health.clone());
        Status {
            idle_hint: self.idle_hint,
            dry_run: self.dry,
            idle_seconds: self.policy.elapsed(now),
            inhibitors: self.inhibitors(observed_at),
            timers: self.policy.timers(now, &self.timeouts()),
            steps: self.steps.status(now, &self.c.steps),
            health,
            last_action: self.last_action.clone(),
            pause,
        }
    }
    fn begin(&mut self, work: Work, automatic: bool, reply: Option<oneshot::Sender<Response>>) {
        // A display command can blank some outputs before it fails or is cancelled.
        if matches!(work, Work::Action(Action::Display)) {
            self.blanked = true;
        }
        let commands = self.c.commands.clone();
        let step_command = match work {
            Work::RunStep(index) => self.c.steps.get(index).map(|step| step.run.clone()),
            Work::RestoreStep(index) => {
                self.c.steps.get(index).and_then(|step| step.resume.clone())
            }
            _ => None,
        };
        let dry = self.dry;
        let task = tokio::spawn(async move {
            if dry {
                return Ok(());
            }
            match work {
                Work::Action(Action::Display) => {
                    actions::execute(&commands.display_off, ACTION_COMMAND_TIMEOUT_SECS).await
                }
                Work::Action(Action::Lock) | Work::PrepareSuspend => {
                    actions::lock(&commands, commands.lock_timeout_seconds).await
                }
                Work::Action(Action::Suspend) => actions::execute(&commands.suspend, 10).await,
                Work::Wake => {
                    actions::execute(&commands.display_on, ACTION_COMMAND_TIMEOUT_SECS).await
                }
                Work::RunStep(_) | Work::RestoreStep(_) => {
                    let command = step_command.ok_or("missing idle step command")?;
                    actions::execute_step(&command, ACTION_COMMAND_TIMEOUT_SECS).await
                }
            }
        });
        self.pending = Some(Pending {
            work,
            automatic,
            cycle: self.cycle,
            reply,
            task,
        });
    }
    fn uninhibited_idle_timer(&self, action: Action, now: u64) -> Option<Timer> {
        if !self.input_idle || self.sleeping {
            return None;
        }
        self.policy
            .timers(now, &self.timeouts())
            .into_iter()
            .find(|timer| timer.action == action && !timer.blocked && !timer.completed)
    }
    fn finished(&mut self, result: Result<(), String>, now: u64) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let action = match pending.work {
            Work::Action(action) => Some(action),
            Work::PrepareSuspend => Some(Action::Suspend),
            Work::Wake => None,
            Work::RunStep(index) | Work::RestoreStep(index) => {
                self.finish_step(
                    index,
                    matches!(pending.work, Work::RestoreStep(_)),
                    result,
                    now,
                );
                return;
            }
        };
        if result.is_ok() && matches!(pending.work, Work::PrepareSuspend) {
            if !pending.automatic
                || (pending.cycle == self.cycle
                    && self
                        .uninhibited_idle_timer(Action::Suspend, now)
                        .is_some_and(|timer| timer.enabled && timer.remaining_seconds == 0))
            {
                self.begin(
                    Work::Action(Action::Suspend),
                    pending.automatic,
                    pending.reply,
                );
            }
            return;
        }
        if matches!(pending.work, Work::Action(Action::Display)) {
            self.wake_requested |= pending.cycle != self.cycle;
        }
        match &result {
            Ok(()) => {
                if let Some(action) = action {
                    if pending.automatic
                        && pending.cycle == self.cycle
                        && self.uninhibited_idle_timer(action, now).is_some()
                    {
                        self.policy.complete(action);
                    }
                } else {
                    self.blanked = false;
                    self.wake_requested = false;
                    self.health.remove("display");
                }
            }
            Err(error) => {
                if let Some(action) = action {
                    let timeouts = self.timeouts();
                    self.policy.failed(action, now, &timeouts);
                } else {
                    self.health.insert("display".into(), error.clone());
                    self.wake_retry_at = now.saturating_add(self.c.timeouts.retry_seconds);
                }
            }
        }
        self.last_action = Some(match &result {
            Ok(()) => format!(
                "{} {:?}",
                if self.dry {
                    "dry-run: would"
                } else {
                    "Completed"
                },
                pending.work
            ),
            Err(error) => format!("Failed {:?}: {error}", pending.work),
        });
        if let Some(reply) = pending.reply {
            let _ = reply.send(Response {
                ok: result.is_ok(),
                message: result.map_or_else(|e| e, |_| "Action completed".into()),
                status: Some(self.status(now)),
            });
        }
    }

    fn finish_step(&mut self, index: usize, restoring: bool, result: Result<(), String>, now: u64) {
        let retry = self.c.timeouts.retry_seconds;
        if restoring {
            self.steps.finish_restore(index, result.is_ok(), now, retry);
        } else {
            self.steps.finish_run(index, result.is_ok(), now, retry);
        }
        let Some(step) = self.c.steps.get(index) else {
            return;
        };
        let phase = if restoring { "resume" } else { "run" };
        let label = format!("step:{}:{phase}", step.name);
        self.last_action = Some(match result {
            Ok(()) => {
                self.health.remove(&label);
                let outcome = if self.dry {
                    "dry-run: would"
                } else {
                    "Completed"
                };
                format!("{outcome} {phase} idle step {}", step.name)
            }
            Err(error) => {
                eprintln!("{}: {}", label.escape_default(), error.escape_default());
                let status = format!("Failed {phase} idle step {}: {error}", step.name);
                self.health.insert(label, error);
                status
            }
        });
    }
}
#[derive(Debug, Clone, Copy)]
enum Work {
    Action(Action),
    PrepareSuspend,
    Wake,
    RunStep(usize),
    RestoreStep(usize),
}
struct Pending {
    work: Work,
    automatic: bool,
    cycle: u64,
    reply: Option<oneshot::Sender<Response>>,
    task: JoinHandle<Result<(), String>>,
}
struct PendingReload {
    reply: oneshot::Sender<Response>,
    result: oneshot::Receiver<Result<Config, String>>,
}

fn config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("vigil/config.kdl")
}

#[derive(Clone)]
struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    fn load_for_session(&self) -> Result<Config, String> {
        let mut config = self.load()?;
        display::configure(&mut config)
            .map_err(|error| format!("{}: {error}", self.path.display()))?;
        Ok(config)
    }

    fn load(&self) -> Result<Config, String> {
        use rustix::fs::{Mode, OFlags, open};

        let describe = |error: &dyn std::fmt::Display| format!("{}: {error}", self.path.display());
        // Opening a FIFO must not wait for a writer before we can reject it.
        let file = match open(
            &self.path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => {
                return Err(format!(
                    "{}: configuration file not found. Use config.example.kdl to set up your locker, display, and suspend actions.",
                    self.path.display()
                ));
            }
            Err(error) => return Err(describe(&error)),
        };
        let metadata = file.metadata().map_err(|error| describe(&error))?;
        if !metadata.is_file() {
            return Err(describe(&"configuration must be a regular file"));
        }
        let too_large = || describe(&"configuration exceeds 1 MiB");
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| describe(&error))?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(too_large());
        }
        let text = std::str::from_utf8(&bytes).map_err(|error| describe(&error))?;
        Config::parse(text).map_err(|error| describe(&error))
    }
}

fn socket_path() -> Result<PathBuf, String> {
    Ok(
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?)
            .join("vigil/control.sock"),
    )
}
async fn serve(path: PathBuf, tx: mpsc::UnboundedSender<Event>) -> Result<(), String> {
    let uid = rustix::process::geteuid().as_raw();
    let parent = path.parent().ok_or("socket needs a parent directory")?;
    if !parent.exists() {
        match std::fs::DirBuilder::new().mode(0o700).create(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", parent.display())),
        }
    }
    let directory =
        std::fs::symlink_metadata(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    if !directory.is_dir() || directory.uid() != uid || directory.mode() & 0o077 != 0 {
        return Err(
            "socket parent must be a non-symlink private directory owned by Vigil's user".into(),
        );
    }
    match std::fs::symlink_metadata(&path) {
        Ok(socket) if socket.file_type().is_socket() && socket.uid() == uid => {
            match timeout(Duration::from_secs(1), UnixStream::connect(&path)).await {
                Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
                Ok(Ok(_)) => return Err("Vigil already owns this control socket".into()),
                Ok(Err(e)) => return Err(format!("{}: {e}", path.display())),
                Err(_) => return Err("control socket probe timed out".into()),
            }
        }
        Ok(_) => return Err("control path must be a socket owned by Vigil's user".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let clients = std::sync::Arc::new(Semaphore::new(32));
        while let Ok((stream, _)) = listener.accept().await {
            if !stream
                .peer_cred()
                .is_ok_and(|credentials| credentials.uid() == uid)
            {
                continue;
            }
            let Ok(permit) = clients.clone().try_acquire_owned() else {
                continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let _permit = permit;
                control_client(stream, &tx).await;
            });
        }
    });
    Ok(())
}

async fn control_client(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    tx: &mpsc::UnboundedSender<Event>,
) {
    let mut frame = Vec::new();
    let mut reader = BufReader::new((&mut stream).take(16_384));
    if !matches!(
        timeout(Duration::from_secs(3), reader.read_until(b'\n', &mut frame)).await,
        Ok(Ok(_))
    ) || frame.last() != Some(&b'\n')
    {
        return;
    }
    let response = match serde_json::from_slice::<Request>(&frame) {
        Ok(request) => {
            let (reply, receive) = oneshot::channel();
            if tx.send(Event::Control(request, reply)).is_err() {
                return;
            }
            match timeout(Duration::from_secs(90), receive).await {
                Ok(Ok(response)) => response,
                _ => return,
            }
        }
        Err(e) => Response {
            ok: false,
            message: format!("invalid request: {e}"),
            status: None,
        },
    };
    if let Ok(mut out) = serde_json::to_vec(&response) {
        out.push(b'\n');
        let _ = timeout(Duration::from_secs(2), stream.write_all(&out)).await;
    }
}
#[tokio::main]
async fn main() {
    if let Err(e) = start().await {
        eprintln!("vigild: {e}");
        std::process::exit(1);
    }
}
async fn start() -> Result<(), String> {
    let mut dry = false;
    let mut check = false;
    let mut config_path_arg = None;
    let mut socket = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "vigild [--config PATH] [--socket PATH] [--dry-run] [--check-config]\nNative Wayland session idle manager. A KDL configuration file is required."
                );
                return Ok(());
            }
            "--version" | "-V" => {
                println!("vigild {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--dry-run" => dry = true,
            "--check-config" => check = true,
            "--config" => {
                config_path_arg = Some(PathBuf::from(
                    args.next().ok_or("--config requires a path")?,
                ))
            }
            "--socket" => {
                socket = Some(PathBuf::from(
                    args.next().ok_or("--socket requires a path")?,
                ))
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    let config_file = ConfigFile {
        path: config_path_arg.unwrap_or_else(config_path),
    };
    if check {
        config_file.load()?;
        println!("Configuration valid: {}", config_file.path.display());
        return Ok(());
    }
    let c = config_file.load_for_session()?;
    let path = match socket {
        Some(p) => p,
        None => socket_path()?,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    serve(path.clone(), tx.clone()).await?;
    let clock = Instant::now();
    let (config_tx, config_rx) = watch::channel((0, c.clone()));
    let (idle_hint_tx, idle_hint_rx) = watch::channel(None);
    let mut idle_hint_task = idle_hint::start(tx.clone(), idle_hint_rx, dry);
    let mut r = Runtime {
        c: c.clone(),
        config_file,
        config_tx,
        revision: 0,
        dry,
        policy: Policy::new(0),
        steps: StepPolicy::new(&c.steps, 0),
        power_source: PowerSource::Unknown,
        sensors: vec![],
        health: BTreeMap::from([
            ("wayland".into(), "initializing".into()),
            ("logind".into(), "initializing".into()),
            ("sensors".into(), "initializing".into()),
        ]),
        sensor_health: BTreeMap::new(),
        input_idle: false,
        effective_idle: false,
        sleeping: false,
        blanked: false,
        pause: IdlePause::default(),
        inhibitors_observed_at: 0,
        pending: None,
        reload: None,
        cycle: 0,
        wake_retry_at: 0,
        wake_requested: false,
        lock_requested: false,
        last_action: None,
        idle_hint: None,
        idle_hint_tx,
    };
    r.observe_inhibitors(0);
    wayland::start(tx.clone());
    logind::start(tx.clone(), config_rx.clone(), dry);
    power::start(tx.clone(), config_rx.clone());
    observers::start(tx.clone(), config_rx);
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    eprintln!(
        "Vigil ready: {}{}",
        path.display(),
        if dry { " (dry-run)" } else { "" }
    );
    loop {
        tokio::select! {
            biased;
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            event = rx.recv() => {
                let Some(event) = event else { break };
                r.event(event, clock.elapsed().as_secs()).await;
            },
            result = async {
                match &mut r.pending {
                    Some(pending) => (&mut pending.task).await.map_err(|e| format!("action task: {e}")).and_then(|r| r),
                    None => std::future::pending().await,
                }
            } => r.finished(result, clock.elapsed().as_secs()),
            loaded = async {
                match &mut r.reload {
                    Some(reload) => (&mut reload.result).await.unwrap_or_else(|error| {
                        Err(format!("read configuration: {error}"))
                    }),
                    None => std::future::pending().await,
                }
            } => r.finish_reload(loaded, clock.elapsed().as_secs()),
            _ = tick.tick() => r.tick(clock.elapsed().as_secs()).await,
        }
    }

    if let Some(pending) = r.pending.take() {
        pending.task.abort();
        let _ = pending.task.await;
    }
    drop(r.idle_hint_tx);
    let cleanup = async {
        if !r.dry
            && timeout(SHUTDOWN_BUDGET, restore_session(&r.c, &r.steps, r.blanked))
                .await
                .is_err()
        {
            eprintln!("timed out restoring displays and idle steps during shutdown");
        }
    };
    let (_, idle_hint) = tokio::join!(cleanup, timeout(SHUTDOWN_BUDGET, &mut idle_hint_task));
    if idle_hint.is_err() {
        idle_hint_task.abort();
        eprintln!("timed out clearing the idle hint during shutdown");
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}

async fn restore_session(config: &Config, steps: &StepPolicy, blanked: bool) {
    if blanked
        && let Err(error) =
            actions::execute(&config.commands.display_on, ACTION_COMMAND_TIMEOUT_SECS).await
    {
        eprintln!("display: wake during shutdown: {}", error.escape_default());
    }
    for index in steps.owned() {
        if let Some(step) = config.steps.get(index)
            && let Some(command) = &step.resume
            && let Err(error) = actions::execute_step(command, ACTION_COMMAND_TIMEOUT_SECS).await
        {
            eprintln!(
                "step:{}:resume during shutdown: {}",
                step.name.escape_default(),
                error.escape_default()
            );
        }
    }
}

impl Runtime {
    fn reset_idle_cycle(&mut self, now: u64) {
        self.policy.activity(now);
        self.steps.activity(now);
        self.cycle += 1;
    }

    fn input(&mut self, idle: bool, now: u64) {
        self.input_idle = idle;
        if !idle {
            self.reset_idle_cycle(now);
        }
    }
    fn explain(&self, action: Action, now: u64) -> String {
        let status = self.status(now);
        let Some(timer) = status.timers.iter().find(|t| t.action == action) else {
            return format!("{action:?}: timer unavailable");
        };
        let state = if !timer.enabled {
            "disabled".to_string()
        } else if self.sleeping {
            "paused during sleep preparation".into()
        } else if timer.blocked {
            "inhibited".into()
        } else if timer.completed {
            "completed for this idle cycle".into()
        } else if !self.input_idle {
            "waiting for inactivity".into()
        } else if timer.remaining_seconds == 0 {
            "due on the next scheduler tick".into()
        } else {
            format!(
                "eligible in {}s ({})",
                timer.remaining_seconds,
                match timer.delay {
                    Some(vigil_core::TimerDelay::Retry) => "retry delay",
                    None => "idle timeout",
                }
            )
        };
        let mut lines = vec![format!(
            "{action:?}: {state}{}",
            if self.dry { " (dry-run)" } else { "" }
        )];
        for inhibitor in status
            .inhibitors
            .iter()
            .filter(|i| i.scope.contains(&action))
        {
            lines.push(format!(
                "  {}: {}",
                inhibitor.id,
                inhibitor.reason.escape_default()
            ));
        }
        for (backend, reason) in status.health {
            lines.push(format!(
                "  Warning: {}: {}",
                backend.escape_default(),
                reason.escape_default()
            ));
        }
        if let Some(last) = status.last_action {
            lines.push(format!("  Last action: {}", last.escape_default()));
        }
        lines.join("\n")
    }
    fn reload_allowed(&self) -> Result<(), String> {
        if self.steps.owned().next().is_some() {
            return Err("Restore the active idle steps before reloading".into());
        }
        if self.pending.is_some() || self.blanked {
            return Err("Wait for the current action or wake displays before reloading".into());
        }
        Ok(())
    }

    fn begin_reload(&mut self, reply: oneshot::Sender<Response>, now: u64) {
        if self.reload.is_some() {
            self.reply(
                reply,
                Err("A configuration reload is already in progress".into()),
                now,
            );
            return;
        }
        if let Err(error) = self.reload_allowed() {
            self.reply(reply, Err(error), now);
            return;
        }
        let file = self.config_file.clone();
        let (loaded, result) = oneshot::channel();
        // A stalled filesystem read must not delay the event loop or shutdown.
        match std::thread::Builder::new()
            .name("vigil-config".into())
            .spawn(move || {
                let _ = loaded.send(file.load_for_session());
            }) {
            Ok(_) => self.reload = Some(PendingReload { reply, result }),
            Err(error) => self.reply(
                reply,
                Err(format!("start configuration reload: {error}")),
                now,
            ),
        }
    }

    fn finish_reload(&mut self, loaded: Result<Config, String>, now: u64) {
        let Some(reload) = self.reload.take() else {
            return;
        };
        let outcome = loaded.and_then(|next| {
            self.reload_allowed()?;
            self.c = next;
            self.steps = StepPolicy::new(&self.c.steps, now);
            self.health.retain(|key, _| !key.starts_with("step:"));
            if !self.c.has_power_overrides() {
                self.power_source = PowerSource::Unknown;
                self.health.remove("power");
            }
            self.revision += 1;
            self.cycle += 1;
            self.policy.activity(now);
            self.sensors.clear();
            self.sensor_health.clear();
            self.health.insert(
                "sensors".into(),
                "Refreshing after configuration reload".into(),
            );
            self.config_tx.send_replace((self.revision, self.c.clone()));
            self.observe_inhibitors(now);
            Ok("Configuration reloaded; idle timers reset, manual pause preserved".into())
        });
        self.reply(reload.reply, outcome, now);
    }

    fn reply(&self, reply: oneshot::Sender<Response>, result: Result<String, String>, now: u64) {
        let _ = reply.send(Response {
            ok: result.is_ok(),
            message: result.unwrap_or_else(|error| error),
            status: Some(self.status(now)),
        });
    }

    async fn control(&mut self, request: Request, now: u64) -> Result<String, String> {
        match request {
            Request::Status => Ok("status".into()),
            Request::Explain { action } => Ok(self.explain(action, now)),
            Request::Pause { seconds } => {
                self.pause.set(now, seconds)?;
                self.observe_inhibitors(now);
                Ok("Automatic idle actions paused".into())
            }
            Request::Toggle => {
                self.pause.toggle(now);
                self.observe_inhibitors(now);
                Ok(if self.pause.status(now).is_some() {
                    "Automatic idle actions paused"
                } else {
                    "Automatic idle handling"
                }
                .into())
            }
            Request::Automatic => {
                self.pause.clear();
                self.observe_inhibitors(now);
                Ok("Automatic idle handling".into())
            }
            Request::Lock | Request::Suspend | Request::Wake | Request::Reload => {
                Err("Request must be dispatched through the event loop".into())
            }
        }
    }
    async fn event(&mut self, event: Event, now: u64) {
        match event {
            Event::IdleHint(value) => self.idle_hint = value,
            Event::InputIdle(idle) => {
                self.input(idle, now);
            }
            Event::EffectiveIdle(idle) => self.effective_idle = idle,
            Event::Health(name, error) => {
                if let Some(e) = error {
                    eprintln!("{name}: {}", e.escape_default());
                    self.health.insert(name, e);
                } else {
                    self.health.remove(&name);
                }
            }
            Event::Sensors(revision, list, health) => {
                if revision != self.revision {
                    return;
                }
                self.health.remove("sensors");
                self.sensors = list;
                self.sensor_health = health;
            }
            Event::SleepSnapshot(preparing) if self.sleeping == preparing => return,
            Event::Sleep(preparing) | Event::SleepSnapshot(preparing) => {
                self.sleeping = preparing;
                if !preparing {
                    self.reset_idle_cycle(now);
                    self.wake_requested = true;
                }
            }
            Event::LockRequested => {
                self.lock_requested = true;
            }
            Event::Power(revision, observed) => {
                if revision != self.revision || !self.c.has_power_overrides() {
                    return;
                }
                let previous = self.timeouts();
                self.power_source = match observed {
                    Ok(source) => {
                        self.health.remove("power");
                        source
                    }
                    Err(error) => {
                        if self.health.get("power") != Some(&error) {
                            eprintln!("power: {}", error.escape_default());
                        }
                        self.health.insert("power".into(), error);
                        PowerSource::Unknown
                    }
                };
                let current = self.timeouts();
                self.policy.power_changed(now, &previous, &current);
            }
            Event::Control(Request::Reload, reply) => {
                self.begin_reload(reply, now);
                return;
            }
            Event::Control(request, reply) => {
                let work = match request {
                    Request::Lock => Some(Work::Action(Action::Lock)),
                    Request::Suspend => Some(Work::PrepareSuspend),
                    Request::Wake => Some(Work::Wake),
                    _ => None,
                };
                if let Some(work) = work {
                    if self.pending.is_none() {
                        if matches!(work, Work::Wake) {
                            self.reset_idle_cycle(now);
                        }
                        self.begin(work, false, Some(reply));
                    } else {
                        let _ = reply.send(Response {
                            ok: false,
                            message: "An action is already in progress".into(),
                            status: Some(self.status(now)),
                        });
                    }
                    return;
                }
                let result = self.control(request, now).await;
                self.reply(reply, result, now);
                return;
            }
        }
        self.observe_inhibitors(now);
    }
    fn update_idle_hint(&mut self, now: u64) {
        let inhibited = !self.inhibitors(now).is_empty();
        let observed = self.input_idle
            && !self.sleeping
            && !self.health.contains_key("wayland")
            && !self.health.contains_key("sensors")
            && !self.health.contains_key("logind")
            && self.sensor_health.is_empty();
        let next = self
            .c
            .session
            .idle_hint(self.policy.elapsed(now), observed, inhibited);
        self.idle_hint_tx.send_if_modified(|value| {
            if *value == next {
                false
            } else {
                *value = next;
                true
            }
        });
    }
    async fn tick(&mut self, now: u64) {
        // Resumed means input is still active until the next one-second idle event.
        if !self.input_idle {
            self.policy.activity(now);
            self.steps.refresh_activity(now);
        }
        self.observe_inhibitors(now);
        self.update_idle_hint(now);
        if self.sleeping {
            return;
        }
        if self.pending.is_some() {
            return;
        }
        if self.lock_requested {
            self.lock_requested = false;
            self.begin(Work::Action(Action::Lock), false, None);
            return;
        }
        let timers = self.policy.timers(now, &self.timeouts());
        let needs_wake = self.wake_requested
            || (self.blanked
                && (!self.input_idle
                    || timers
                        .iter()
                        .any(|t| t.action == Action::Display && t.blocked)));
        if needs_wake && now >= self.wake_retry_at {
            self.begin(Work::Wake, false, None);
            return;
        }
        if let Some(index) = self.steps.next_restore(now) {
            self.steps.start_restore(index);
            self.begin(Work::RestoreStep(index), true, None);
            return;
        }
        if needs_wake {
            return;
        }
        if let Some(timer) = timers
            .iter()
            .find(|t| t.enabled && !t.blocked && !t.completed && t.remaining_seconds == 0)
        {
            let work = if timer.action == Action::Suspend {
                Work::PrepareSuspend
            } else {
                Work::Action(timer.action)
            };
            self.begin(work, true, None);
            return;
        }
        if self.input_idle
            && let Some(index) = self.steps.next_run(now, &self.c.steps)
            && let Some(step) = self.c.steps.get(index)
        {
            self.steps.start_run(index, step.resume.is_some());
            self.begin(Work::RunStep(index), true, None);
        }
    }
}

#[cfg(test)]
const TEST_ACTIONS_KDL: &str = r#"
    general {
        command "noop" "/bin/true"
        lock-unit "vigil-test-lock.service"
    }
    screen-off at="15m" { run "noop"; resume "noop"; }
    suspend at="30m" { run "noop"; }
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use vigil_core::StepState;

    #[tokio::test]
    async fn control_rejects_incomplete_and_oversized_frames() {
        let mut oversized = serde_json::to_vec(&Request::Suspend).unwrap();
        oversized.resize(16_384, b' ');
        oversized.push(b'\n');
        for frame in [serde_json::to_vec(&Request::Suspend).unwrap(), oversized] {
            let (mut client, server) = tokio::io::duplex(frame.len());
            let (tx, mut rx) = mpsc::unbounded_channel();
            client.write_all(&frame).await.unwrap();
            client.shutdown().await.unwrap();

            control_client(server, &tx).await;

            assert!(matches!(
                rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        }
    }

    fn runtime() -> Runtime {
        let c = Config::parse(TEST_ACTIONS_KDL).unwrap();
        Runtime {
            c: c.clone(),
            config_file: ConfigFile {
                path: PathBuf::new(),
            },
            config_tx: watch::channel((0, c)).0,
            revision: 0,
            dry: true,
            policy: Policy::new(0),
            steps: StepPolicy::new(&[], 0),
            power_source: PowerSource::Unknown,
            sensors: vec![],
            health: BTreeMap::new(),
            sensor_health: BTreeMap::new(),
            input_idle: true,
            effective_idle: true,
            sleeping: false,
            blanked: false,
            pause: IdlePause::default(),
            inhibitors_observed_at: 0,
            pending: None,
            reload: None,
            cycle: 0,
            wake_retry_at: 0,
            wake_requested: false,
            lock_requested: false,
            last_action: None,
            idle_hint: None,
            idle_hint_tx: watch::channel(None).0,
        }
    }
    async fn finish(r: &mut Runtime, now: u64) {
        let result = (&mut r.pending.as_mut().unwrap().task).await.unwrap();
        r.finished(result, now);
    }
    async fn reload(runtime: &mut Runtime, now: u64) -> Result<String, String> {
        let (reply, response) = oneshot::channel();
        runtime
            .event(Event::Control(Request::Reload, reply), now)
            .await;
        if let Some(pending) = runtime.reload.as_mut() {
            let loaded = (&mut pending.result).await.unwrap();
            runtime.finish_reload(loaded, now);
        }
        let response = response.await.unwrap();
        if response.ok {
            Ok(response.message)
        } else {
            Err(response.message)
        }
    }
    fn step_runtime(text: &str) -> Runtime {
        let mut r = runtime();
        r.c = Config::parse(text).unwrap();
        r.steps = StepPolicy::new(&r.c.steps, 0);
        r
    }

    #[tokio::test]
    async fn named_steps_follow_builtin_ties_and_restore_in_reverse_run_order() {
        let mut r = step_runtime(
            r#"
            general {
                command "noop" "/bin/true"
                locker "noop"
            }
            screen-off at="off" { run "noop"; resume "noop"; }
            lock at="2s"
            suspend at="off" { run "noop"; }
            step "later" at="3s" { run "noop"; resume "noop"; }
            step "earlier" at="2s" { run "noop"; resume "noop"; }
            "#,
        );
        r.tick(2).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::Action(Action::Lock)
        ));
        finish(&mut r, 2).await;
        r.tick(2).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::RunStep(1)));
        finish(&mut r, 2).await;
        assert_eq!(r.status(2).steps[1].state, StepState::Active);
        r.tick(3).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::RunStep(0)));
        finish(&mut r, 3).await;
        assert_eq!(r.status(3).steps[0].state, StepState::Active);
        let error = reload(&mut r, 3).await.unwrap_err();
        assert!(error.contains("Restore the active idle steps"));

        r.event(Event::InputIdle(false), 4).await;
        r.tick(4).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::RestoreStep(0)
        ));
        finish(&mut r, 4).await;
        r.tick(4).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::RestoreStep(1)
        ));
        finish(&mut r, 4).await;
        assert_eq!(r.status(4).steps[1].state, StepState::Waiting);
        r.tick(10).await;
        assert_eq!(r.status(10).steps[1].remaining_seconds, 2);
        assert!(r.pending.is_none());
    }

    #[tokio::test]
    async fn short_display_inhibitor_stales_running_step_and_cleanup_retry_allows_lock() {
        let mut r = step_runtime(
            r#"
            general {
                command "noop" "/bin/true"
                locker "noop"
                retry "5s"
            }
            screen-off at="off" { run "noop"; resume "noop"; }
            lock at="4s"
            suspend at="off" { run "noop"; }
            step "dim" at="1s" { run "noop"; resume "noop"; }
            "#,
        );
        let event = |scope: Vec<Action>| {
            Event::Sensors(
                0,
                scope
                    .into_iter()
                    .map(|action| Inhibitor {
                        id: "fixture".into(),
                        reason: "Fixture".into(),
                        scope: vec![action],
                    })
                    .collect(),
                BTreeMap::new(),
            )
        };
        r.event(event(vec![Action::Suspend]), 0).await;
        r.tick(1).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::RunStep(0)));
        r.event(event(vec![Action::Display]), 2).await;
        r.event(event(vec![]), 2).await;
        finish(&mut r, 2).await;
        assert_eq!(r.status(2).steps[0].state, StepState::RestorePending);
        r.tick(2).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::RestoreStep(0)
        ));
        let _ = (&mut r.pending.as_mut().unwrap().task).await.unwrap();
        r.finished(Err("restore fixture failure".into()), 2);
        assert_eq!(
            r.status(2).health["step:dim:resume"],
            "restore fixture failure"
        );
        r.tick(3).await;
        assert!(r.pending.is_none());
        r.tick(4).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::Action(Action::Lock)
        ));
        finish(&mut r, 4).await;
        r.tick(7).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::RestoreStep(0)
        ));
        finish(&mut r, 7).await;
        assert!(!r.status(7).health.contains_key("step:dim:resume"));
    }

    fn only_suspend(r: &mut Runtime) {
        r.c.timeouts.display_seconds = 0;
        r.c.timeouts.lock_seconds = 0;
    }
    #[tokio::test]
    async fn pause_replaces_expires_and_preserves_playback() {
        let mut r = runtime();
        r.control(Request::Pause { seconds: Some(10) }, 2000)
            .await
            .unwrap();
        r.control(Request::Pause { seconds: Some(30) }, 2005)
            .await
            .unwrap();
        assert_eq!(r.status(2010).pause.unwrap().remaining_seconds, Some(25));
        let audio = Inhibitor {
            id: "audio".into(),
            reason: "Playback".into(),
            scope: ACTIONS.to_vec(),
        };
        r.event(Event::Sensors(0, vec![audio], BTreeMap::new()), 2010)
            .await;
        r.tick(2035).await;
        assert!(r.status(2035).pause.is_none());
        assert!(r.status(2035).timers.iter().all(|t| t.blocked));
        r.control(Request::Automatic, 2036).await.unwrap();
        assert_eq!(r.status(2036).inhibitors.len(), 1);
        r.event(Event::Sensors(0, vec![], BTreeMap::new()), 2037)
            .await;
        let status = r.status(2037);
        assert_eq!(status.timers[0].remaining_seconds, 900);
        assert_eq!(status.timers[2].remaining_seconds, 1800);
        r.tick(2037).await;
        assert!(r.pending.is_none());
    }
    #[tokio::test]
    async fn status_polling_does_not_change_inhibitor_release_timing() {
        for poll in [false, true] {
            let mut r = runtime();
            let audio = Inhibitor {
                id: "audio".into(),
                reason: "Playback".into(),
                scope: vec![Action::Suspend],
            };
            r.event(Event::Sensors(0, vec![audio], BTreeMap::new()), 2000)
                .await;
            if poll {
                assert!(r.status(2001).timers[2].blocked);
            }
            // Both observations arrive before the next timer tick.
            r.event(Event::Sensors(0, vec![], BTreeMap::new()), 2001)
                .await;
            assert_eq!(r.status(2002).timers[2].remaining_seconds, 1799);
            r.control(Request::Pause { seconds: Some(3) }, 2002)
                .await
                .unwrap();
            if poll {
                let (reply, response) = oneshot::channel();
                r.event(Event::Control(Request::Status, reply), 2005).await;
                let status = response.await.unwrap().status.unwrap();
                assert!(status.pause.is_some());
                assert!(status.timers[2].blocked);
            }
            r.tick(2005).await;
            let status = r.status(2007);
            assert!(status.pause.is_none());
            assert!(!status.timers[2].blocked);
            assert_eq!(status.timers[2].remaining_seconds, 1798);
        }
    }

    #[tokio::test]
    async fn slow_lock_keeps_control_responsive_and_input_cancels_auto_suspend() {
        let mut r = runtime();
        only_suspend(&mut r);
        let (done, wait) = oneshot::channel();
        r.pending = Some(Pending {
            work: Work::PrepareSuspend,
            automatic: true,
            cycle: 0,
            reply: None,
            task: tokio::spawn(async move {
                wait.await.unwrap();
                Ok(())
            }),
        });
        let (reply, response) = oneshot::channel();
        r.event(Event::Control(Request::Status, reply), 2000).await;
        assert!(response.await.unwrap().ok);
        r.event(Event::InputIdle(false), 2001).await;
        r.event(Event::InputIdle(true), 2002).await;
        done.send(()).unwrap();
        finish(&mut r, 2003).await;
        assert!(r.pending.is_none());
        r.tick(2003).await;
        assert!(r.pending.is_none());
    }
    #[tokio::test]
    async fn new_inhibitor_or_sleep_prevents_suspend_after_lock() {
        for sleeping in [false, true] {
            let mut r = runtime();
            only_suspend(&mut r);
            r.tick(2000).await;
            assert!(matches!(
                r.pending.as_ref().unwrap().work,
                Work::PrepareSuspend
            ));
            if sleeping {
                r.event(Event::Sleep(true), 2001).await;
            } else {
                r.control(Request::Pause { seconds: None }, 2001)
                    .await
                    .unwrap();
            }
            finish(&mut r, 2002).await;
            assert!(r.pending.is_none());
        }
    }
    #[tokio::test]
    async fn failed_lock_never_suspends_and_retries_from_completion_time() {
        let mut r = runtime();
        only_suspend(&mut r);
        r.tick(2000).await;
        (&mut r.pending.as_mut().unwrap().task)
            .await
            .unwrap()
            .unwrap();
        r.finished(Err("locker failed".into()), 2010);
        assert!(r.pending.is_none());
        assert_eq!(r.status(2011).timers[2].remaining_seconds, 29);
    }
    #[tokio::test]
    async fn suspend_requires_lock_completion_and_explicit_request_bypasses_pause() {
        let mut r = runtime();
        r.control(Request::Pause { seconds: None }, 0)
            .await
            .unwrap();
        let (reply, response) = oneshot::channel();
        r.event(Event::Control(Request::Suspend, reply), 2000).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::PrepareSuspend
        ));
        finish(&mut r, 2001).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::Action(Action::Suspend)
        ));
        finish(&mut r, 2002).await;
        assert!(response.await.unwrap().ok);
    }
    #[tokio::test]
    async fn activity_during_blanking_restores_display_without_completing_new_cycle() {
        let mut r = runtime();
        r.tick(1000).await;
        r.event(Event::InputIdle(false), 1001).await;
        r.event(Event::InputIdle(true), 1002).await;
        finish(&mut r, 1002).await;
        assert!(r.blanked);
        r.tick(1002).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::Wake));
        finish(&mut r, 1003).await;
        assert!(!r.blanked);
        assert!(!r.status(1003).timers[0].completed);
    }
    fn fixture_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("vigil-{name}-{}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        path
    }

    #[tokio::test]
    async fn input_restores_displays_after_a_command_partially_blanked_them() {
        let dir = fixture_dir("partial-display");
        let display = dir.join("display");
        let command = |script: &str| {
            vec![
                "/bin/sh".into(),
                "-c".into(),
                script.into(),
                "fixture".into(),
                display.to_string_lossy().into_owned(),
            ]
        };
        let mut r = runtime();
        r.dry = false;
        r.c.commands.display_off = command("printf off > \"$1\"; exit 1");
        r.c.commands.display_on = command("printf on > \"$1\"");
        r.tick(1000).await;
        r.event(Event::InputIdle(false), 1001).await;
        finish(&mut r, 1001).await;
        assert!(r.blanked);
        assert_eq!(std::fs::read_to_string(&display).unwrap(), "off");

        r.tick(1001).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::Wake));
        finish(&mut r, 1002).await;
        assert!(!r.blanked);
        assert_eq!(std::fs::read_to_string(&display).unwrap(), "on");
        assert!(!r.status(1002).timers[0].completed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn shutdown_restores_display_then_steps_in_reverse_order_after_a_failure() {
        let dir = fixture_dir("shutdown-display-steps");
        let path = dir.join("trace");
        let mut r = step_runtime(&format!(
            r##"
            general {{
                command "noop" "/bin/true"
                locker "noop"
                command "wake" "/bin/sh" "-c" #"echo wake >> "$1""# "fixture" {path:?}
                command "first-run" "/bin/sh" "-c" #"echo first-run >> "$1""# "fixture" {path:?}
                command "first-resume" "/bin/sh" "-c" #"echo first-resume >> "$1""# "fixture" {path:?}
                command "second-run" "/bin/sh" "-c" #"echo second-run >> "$1"; exit 1"# "fixture" {path:?}
                command "second-resume" "/bin/sh" "-c" #"echo second-resume >> "$1""# "fixture" {path:?}
            }}
            screen-off at="1s" {{ run "noop"; resume "wake"; }}
            lock at="off"
            suspend at="off" {{ run "noop"; }}
            step "first" at="2s" {{ run "first-run"; resume "first-resume"; }}
            step "second" at="3s" {{ run "second-run"; resume "second-resume"; }}
            "##
        ));
        r.dry = false;
        for now in [1, 2, 3] {
            r.tick(now).await;
            finish(&mut r, now).await;
        }
        assert_eq!(r.status(3).steps[1].state, StepState::RestorePending);
        restore_session(&r.c, &r.steps, r.blanked).await;
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "first-run\nsecond-run\nwake\nsecond-resume\nfirst-resume\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn continuous_input_disconnect_and_resume_reset_idle() {
        let mut r = runtime();
        r.input_idle = false;
        r.tick(10000).await;
        assert!(r.pending.is_none());
        r.event(Event::InputIdle(true), 10001).await;
        r.event(
            Event::Health("wayland".into(), Some("disconnected".into())),
            12000,
        )
        .await;
        r.tick(12000).await;
        assert!(r.pending.is_none());
        r.event(Event::InputIdle(false), 12001).await;
        r.event(Event::Health("wayland".into(), None), 12001).await;
        assert_eq!(r.status(12001).idle_seconds, 0);
        r.input_idle = true;
        r.event(Event::Sleep(true), 12002).await;
        r.event(Event::Sleep(false), 14000).await;
        assert_eq!(r.status(14000).idle_seconds, 0);
        r.tick(14000).await;
        finish(&mut r, 14001).await;
        assert!(!r.blanked);
    }
    #[tokio::test]
    async fn sleep_snapshot_recovers_a_missed_resume_without_resetting_awake_timers() {
        let mut r = runtime();
        only_suspend(&mut r);
        r.event(Event::SleepSnapshot(false), 10).await;
        assert_eq!(r.policy.elapsed(10), 10);
        assert!(!r.wake_requested);

        r.event(Event::Sleep(true), 20).await;
        r.event(
            Event::Health("logind".into(), Some("disconnected".into())),
            21,
        )
        .await;
        r.event(Event::SleepSnapshot(true), 22).await;
        r.tick(2000).await;
        assert!(r.pending.is_none());

        r.event(Event::SleepSnapshot(false), 2001).await;
        r.event(Event::Health("logind".into(), None), 2001).await;
        assert_eq!(r.policy.elapsed(2001), 0);
        r.tick(2001).await;
        assert!(matches!(r.pending.as_ref().unwrap().work, Work::Wake));
        finish(&mut r, 2002).await;
        r.tick(3801).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::PrepareSuspend
        ));
    }
    #[tokio::test]
    async fn power_changes_retime_affected_actions_and_cancel_pending_auto_suspend() {
        let mut r = runtime();
        r.c = Config::parse(
            r#"
            general {
                command "noop" "/bin/true"
                lock-unit "vigil-test-lock.service"
            }
            screen-off at="30s" { run "noop"; resume "noop"; }
            lock at="50s"
            suspend at="1m" { run "noop"; }
            on-ac { suspend at="2m"; }
            on-battery { suspend at="10s"; }
            "#,
        )
        .unwrap();
        r.tick(30).await;
        finish(&mut r, 30).await;
        r.event(Event::Power(1, Ok(PowerSource::Ac)), 34).await;
        assert_eq!(r.power_source, PowerSource::Unknown);
        r.event(Event::Power(0, Ok(PowerSource::Battery)), 35).await;
        let status = r.status(35);
        assert!(status.timers[0].completed);
        assert_eq!(status.timers[1].remaining_seconds, 15);
        assert_eq!(status.timers[2].remaining_seconds, 10);
        r.tick(44).await;
        assert!(r.pending.is_none());
        r.tick(45).await;
        assert!(matches!(
            r.pending.as_ref().unwrap().work,
            Work::PrepareSuspend
        ));

        r.event(Event::Power(0, Ok(PowerSource::Ac)), 46).await;
        finish(&mut r, 46).await;
        assert!(r.pending.is_none());
        assert_eq!(r.status(46).timers[2].remaining_seconds, 120);
        r.control(Request::Pause { seconds: Some(30) }, 46)
            .await
            .unwrap();
        r.event(Event::Power(0, Err("disconnected".into())), 47)
            .await;
        let status = r.status(47);
        assert_eq!(r.power_source, PowerSource::Unknown);
        assert_eq!(status.timers[2].remaining_seconds, 60);
        assert!(status.timers[2].blocked);
        assert_eq!(status.pause.unwrap().remaining_seconds, Some(29));
        assert_eq!(status.health["power"], "disconnected");
        assert_eq!(r.revision, 0);
    }

    #[tokio::test]
    async fn already_started_display_action_completes_after_power_change_if_uninhibited() {
        for inhibited in [false, true] {
            let mut r = runtime();
            r.c = Config::parse(
                r#"
                general {
                    command "noop" "/bin/true"
                    lock-unit "vigil-test-lock.service"
                }
                screen-off at="5s" { run "noop"; resume "noop"; }
                suspend at="30m" { run "noop"; }
                on-battery { screen-off at="20s"; }
                "#,
            )
            .unwrap();
            r.tick(5).await;
            assert!(matches!(
                r.pending.as_ref().unwrap().work,
                Work::Action(Action::Display)
            ));
            r.event(Event::Power(0, Ok(PowerSource::Battery)), 6).await;
            if inhibited {
                let inhibitor = Inhibitor {
                    id: "media".into(),
                    reason: "Media playback".into(),
                    scope: vec![Action::Display],
                };
                r.event(Event::Sensors(0, vec![inhibitor], BTreeMap::new()), 6)
                    .await;
            }
            finish(&mut r, 6).await;
            assert_eq!(r.status(6).timers[0].completed, !inhibited);
            r.tick(26).await;
            if inhibited {
                assert!(matches!(r.pending.as_ref().unwrap().work, Work::Wake));
            } else {
                assert!(r.pending.is_none());
            }
        }
    }

    #[tokio::test]
    async fn reload_preserves_pause_rejects_invalid_config_and_stale_observations() {
        let mut r = runtime();
        let dir = std::env::temp_dir().join(format!("vigil-reload-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        r.config_file.path = dir.join("config.kdl");
        r.control(Request::Pause { seconds: None }, 0)
            .await
            .unwrap();
        std::fs::write(
            &r.config_file.path,
            format!("{TEST_ACTIONS_KDL}\nlock at=\"42s\""),
        )
        .unwrap();
        reload(&mut r, 2000).await.unwrap();
        assert_eq!(r.c.timeouts.lock_seconds, 42);
        assert!(r.status(2000).pause.is_some());
        r.event(Event::Sensors(0, vec![], BTreeMap::new()), 2001)
            .await;
        assert!(r.health.contains_key("sensors"));
        r.event(Event::Sensors(1, vec![], BTreeMap::new()), 2002)
            .await;
        assert!(!r.health.contains_key("sensors"));
        std::fs::write(&r.config_file.path, "typo #true").unwrap();
        assert!(reload(&mut r, 2003).await.is_err());
        assert_eq!(r.c.timeouts.lock_seconds, 42);
        assert!(r.explain(Action::Lock, 2003).contains("inhibited"));
        let without_locker = TEST_ACTIONS_KDL.replace("lock-unit \"vigil-test-lock.service\"", "");
        std::fs::write(&r.config_file.path, without_locker).unwrap();
        let no_locker = reload(&mut r, 2004).await.unwrap_err();
        assert!(no_locker.contains("locker"));
        assert_eq!(r.c.timeouts.lock_seconds, 42);
        assert!(r.status(2004).pause.is_some());
        std::fs::remove_file(&r.config_file.path).unwrap();
        let no_file = reload(&mut r, 2005).await.unwrap_err();
        assert!(no_file.contains("configuration file not found"));
        assert!(no_file.contains(r.config_file.path.to_str().unwrap()));
        assert_eq!(r.c.timeouts.lock_seconds, 42);
        assert!(r.status(2005).pause.is_some());
        assert_eq!(r.revision, 1);
        assert_eq!(r.config_tx.borrow().0, 1);
        std::fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn reload_rejects_oversized_and_nonregular_inputs_without_changing_config() {
        let dir = fixture_dir("bounded-config");
        let mut r = runtime();
        r.config_file.path = dir.join("config.kdl");
        let path = r.config_file.path.clone();
        File::create(&path)
            .unwrap()
            .set_len(MAX_CONFIG_BYTES + 1)
            .unwrap();
        assert!(
            reload(&mut r, 5)
                .await
                .unwrap_err()
                .contains("exceeds 1 MiB")
        );
        std::fs::remove_file(&path).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
        assert!(
            timeout(Duration::from_secs(2), reload(&mut r, 6))
                .await
                .unwrap()
                .unwrap_err()
                .contains("regular file")
        );
        assert_eq!(r.revision, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn pending_reload_allows_control_and_rechecks_restore_ownership() {
        let mut r = runtime();
        let (loaded, result) = oneshot::channel();
        let (reply, response) = oneshot::channel();
        r.reload = Some(PendingReload { reply, result });

        let (reply, duplicate) = oneshot::channel();
        r.event(Event::Control(Request::Reload, reply), 1).await;
        assert!(!duplicate.await.unwrap().ok);
        let (reply, status) = oneshot::channel();
        r.event(Event::Control(Request::Status, reply), 2).await;
        assert!(status.await.unwrap().ok);

        r.tick(1000).await;
        finish(&mut r, 1001).await;
        loaded
            .send(Ok(Config::parse(TEST_ACTIONS_KDL).unwrap()))
            .unwrap();
        let parsed = (&mut r.reload.as_mut().unwrap().result).await.unwrap();
        r.finish_reload(parsed, 1002);
        let rejected = response.await.unwrap();
        assert!(!rejected.ok);
        assert!(rejected.message.contains("wake displays"));
        assert_eq!(r.revision, 0);
    }
}
