use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};

use rustix::fs::{Mode, OFlags, open};
use vigil_core::Config;

#[derive(Debug, PartialEq, Eq)]
enum Compositor {
    Niri,
    Umbriel,
    Hyprland,
}

pub fn configure(config: &mut Config) -> Result<(), String> {
    if !config.commands.display_off.is_empty() {
        return Ok(());
    }

    let unknown = || {
        "cannot identify one compositor for display power. Start Vigil with the session's Wayland and IPC environment, or set both `screen-off` `run` and `resume` commands".to_owned()
    };
    let runtime = env::var_os("XDG_RUNTIME_DIR").ok_or_else(unknown)?;
    let runtime = Path::new(&runtime);
    let wayland = env::var_os("WAYLAND_DISPLAY").ok_or_else(unknown)?;
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return Err(unknown());
    }
    let path = runtime.join(wayland);
    let display = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(unknown)?;
    if path.parent() != Some(runtime) || !session_socket(&path) {
        return Err(unknown());
    }

    let niri = env::var_os("NIRI_SOCKET");
    let umbriel = env::var_os("UMBRIEL_SOCKET");
    let hyprland = env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let compositor = detect(
        runtime,
        display,
        niri.as_deref(),
        umbriel.as_deref(),
        hyprland.as_deref(),
    )
    .ok_or_else(unknown)?;
    let (off, on): (&[&str], &[&str]) = match compositor {
        Compositor::Niri => (
            &["niri", "msg", "action", "power-off-monitors"],
            &["niri", "msg", "action", "power-on-monitors"],
        ),
        Compositor::Umbriel => (
            &["umbriel", "msg", "dpms-off"],
            &["umbriel", "msg", "dpms-on"],
        ),
        Compositor::Hyprland => (
            &[
                "hyprctl",
                "dispatch",
                "hl.dsp.dpms({ action = \"disable\" })",
            ],
            &[
                "hyprctl",
                "dispatch",
                "hl.dsp.dpms({ action = \"enable\" })",
            ],
        ),
    };
    config.commands.display_off = off.iter().map(|arg| (*arg).to_owned()).collect();
    config.commands.display_on = on.iter().map(|arg| (*arg).to_owned()).collect();
    Ok(())
}

fn detect(
    runtime: &Path,
    display: &str,
    niri: Option<&OsStr>,
    umbriel: Option<&OsStr>,
    hyprland: Option<&str>,
) -> Option<Compositor> {
    let niri = niri.map(Path::new).is_some_and(|path| {
        path.parent() == Some(runtime)
            && path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| {
                    name.strip_prefix(&format!("niri.{display}."))
                        .and_then(|name| name.strip_suffix(".sock"))
                        .is_some_and(|pid| pid.parse::<u32>().is_ok())
                })
            && session_socket(path)
    });
    let umbriel_path = runtime.join(format!("umbriel-{display}.sock"));
    let umbriel =
        umbriel.is_none_or(|path| Path::new(path) == umbriel_path) && session_socket(&umbriel_path);
    let hyprland = hyprland.is_some_and(|signature| {
        if signature.is_empty()
            || !signature
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return false;
        }
        let instance = runtime.join("hypr").join(signature);
        session_socket(&instance.join(".socket.sock"))
            && hyprland_display(&instance.join("hyprland.lock"), display)
    });
    match (niri, umbriel, hyprland) {
        (true, false, false) => Some(Compositor::Niri),
        (false, true, false) => Some(Compositor::Umbriel),
        (false, false, true) => Some(Compositor::Hyprland),
        _ => None,
    }
}

fn session_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.file_type().is_socket() && metadata.uid() == rustix::process::geteuid().as_raw()
    })
}

fn hyprland_display(lock: &Path, display: &str) -> bool {
    let Ok(fd) = open(
        lock,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) else {
        return false;
    };
    let file = File::from(fd);
    let mut contents = String::new();
    file.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 1024)
        && file.take(1025).read_to_string(&mut contents).is_ok()
        && contents.lines().nth(1) == Some(display)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::DirBuilderExt, net::UnixListener};

    #[test]
    #[ignore = "requires permission to bind private Unix sockets"]
    fn finds_only_the_compositor_for_the_requested_display() {
        let runtime = env::temp_dir().join(format!("vigild-dpms-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        let niri_path = runtime.join("niri.wayland-1.123.sock");
        let umbriel_path = runtime.join("umbriel-wayland-2.sock");
        let instance = runtime.join("hypr/test_123");
        fs::create_dir_all(&instance).unwrap();
        let _niri = UnixListener::bind(&niri_path).unwrap();
        let _umbriel = UnixListener::bind(&umbriel_path).unwrap();
        let _hyprland = UnixListener::bind(instance.join(".socket.sock")).unwrap();
        fs::write(instance.join("hyprland.lock"), "789\nwayland-3\n").unwrap();

        let detect_for = |display| {
            detect(
                &runtime,
                display,
                Some(niri_path.as_os_str()),
                Some(umbriel_path.as_os_str()),
                Some("test_123"),
            )
        };
        assert_eq!(detect_for("wayland-1"), Some(Compositor::Niri));
        assert_eq!(detect_for("wayland-2"), Some(Compositor::Umbriel));
        assert_eq!(detect_for("wayland-3"), Some(Compositor::Hyprland));
        assert_eq!(detect_for("wayland-4"), None);
        assert_eq!(
            detect(&runtime, "wayland-2", None, None, None),
            Some(Compositor::Umbriel)
        );
        fs::write(instance.join("hyprland.lock"), "789\nwayland-2\n").unwrap();
        assert_eq!(detect_for("wayland-2"), None);

        fs::remove_dir_all(runtime).unwrap();
    }
}
