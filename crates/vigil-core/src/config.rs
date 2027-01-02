use super::{Action, ActivityConfig, Config, Fullscreen, IdleStep, Locker, duration};
use kdl::{KdlDocument, KdlEntry, KdlError, KdlNode};
use std::collections::{BTreeMap, BTreeSet};

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let doc = KdlDocument::parse_v2(text).map_err(syntax_error)?;
        let mut config = Self::default();
        let (steps, nodes): (Vec<_>, Vec<_>) =
            doc.nodes().iter().partition(|node| name(node) == "step");
        let mut nodes = unique_nodes(nodes)?;
        let commands = match nodes.remove("general") {
            Some(general) => parse_general(&mut config, block(general)?)?,
            None => BTreeMap::new(),
        };
        for (name, node) in nodes {
            match name {
                "activity" => parse_activity(&mut config.activity, block(node)?)?,
                "on-ac" => config.ac_timeouts = power_timeouts(node)?,
                "on-battery" => config.battery_timeouts = power_timeouts(node)?,
                _ => parse_action(&mut config, node, &commands)?,
            }
        }
        config.steps = steps
            .into_iter()
            .map(|node| parse_step(node, &commands))
            .collect::<Result<_, _>>()?;
        config.validate()?;
        Ok(config)
    }
}

fn syntax_error(error: KdlError) -> String {
    let Some(diagnostic) = error.diagnostics.first() else {
        return error.to_string();
    };
    let offset = diagnostic.span.offset().min(error.input.len());
    let prefix = &error.input.as_bytes()[..offset];
    let line = prefix.iter().filter(|&&byte| byte == b'\n').count() + 1;
    format!("KDL syntax error on line {line} (byte {offset}): {diagnostic}")
}

fn name(node: &KdlNode) -> &str {
    node.name().value()
}

fn unique_nodes<'a>(
    nodes: impl IntoIterator<Item = &'a KdlNode>,
) -> Result<BTreeMap<&'a str, &'a KdlNode>, String> {
    let mut by_name = BTreeMap::new();
    for node in nodes {
        if by_name.insert(name(node), node).is_some() {
            return Err(format!("duplicate node `{}`", name(node)));
        }
    }
    Ok(by_name)
}

fn block(node: &KdlNode) -> Result<&[KdlNode], String> {
    match node.children() {
        Some(children) if node.ty().is_none() && node.entries().is_empty() => Ok(children.nodes()),
        _ => Err(format!("expected a plain `{}` block", name(node))),
    }
}

fn arguments(node: &KdlNode) -> Result<&[KdlEntry], String> {
    if node.children().is_some() {
        return Err(format!("expected plain arguments on `{}`", name(node)));
    }
    positional_entries(node)
}

fn positional_entries(node: &KdlNode) -> Result<&[KdlEntry], String> {
    if node.ty().is_some()
        || node
            .entries()
            .iter()
            .any(|entry| entry.name().is_some() || entry.ty().is_some())
    {
        return Err(format!("expected plain arguments on `{}`", name(node)));
    }
    Ok(node.entries())
}

fn argument(node: &KdlNode) -> Result<&KdlEntry, String> {
    match arguments(node)? {
        [entry] => Ok(entry),
        _ => Err(format!("expected one argument on `{}`", name(node))),
    }
}

fn string_argument(node: &KdlNode) -> Result<&str, String> {
    argument(node)?
        .value()
        .as_string()
        .ok_or_else(|| format!("expected a string on `{}`", name(node)))
}

fn bool_argument(node: &KdlNode) -> Result<bool, String> {
    argument(node)?
        .value()
        .as_bool()
        .ok_or_else(|| format!("expected #true or #false on `{}`", name(node)))
}

fn seconds(node: &KdlNode, value: &str, allow_off: bool) -> Result<u64, String> {
    if allow_off && value == "off" {
        return Ok(0);
    }
    duration(value).map_err(|error| format!("`{}` {error}", name(node)))
}

fn action(value: &str) -> Result<Action, String> {
    match value {
        "screen-off" => Ok(Action::Display),
        "lock" => Ok(Action::Lock),
        "suspend" => Ok(Action::Suspend),
        _ => Err(format!("unknown action `{value}`")),
    }
}

fn action_timeout(node: &KdlNode) -> Result<u64, String> {
    if node.ty().is_none()
        && let [entry] = node.entries()
        && let Some(value) = at_value(entry)
    {
        return seconds(node, value, true);
    }
    Err(format!(
        "expected exactly one string `at` property on `{}`",
        name(node)
    ))
}

fn at_value(entry: &KdlEntry) -> Option<&str> {
    if entry.name().is_some_and(|name| name.value() == "at") && entry.ty().is_none() {
        return entry.value().as_string();
    }
    None
}

fn scope(node: &KdlNode) -> Result<Vec<Action>, String> {
    let mut scope = Vec::new();
    for entry in arguments(node)? {
        let value = entry
            .value()
            .as_string()
            .ok_or_else(|| format!("expected an action name on `{}`", name(node)))?;
        let action = action(value)?;
        if scope.contains(&action) {
            return Err(format!("duplicate action `{value}` in `{}`", name(node)));
        }
        scope.push(action);
    }
    Ok(scope)
}

type CommandsByName = BTreeMap<String, Vec<String>>;

fn command(node: &KdlNode, commands: &CommandsByName) -> Result<Vec<String>, String> {
    let reference = string_argument(node)?;
    commands
        .get(reference)
        .cloned()
        .ok_or_else(|| format!("`{}` references unknown command `{reference}`", name(node)))
}

fn parse_general(config: &mut Config, nodes: &[KdlNode]) -> Result<CommandsByName, String> {
    let mut commands = BTreeMap::new();
    let mut settings = BTreeSet::new();
    let mut locker = None;
    for node in nodes {
        if name(node) == "command" {
            let argv = arguments(node)?
                .iter()
                .map(|entry| {
                    entry
                        .value()
                        .as_string()
                        .ok_or("command names and arguments must be strings")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let [name, executable, ..] = argv.as_slice() else {
                return Err("command requires a name and an executable".into());
            };
            if name.is_empty() || executable.is_empty() {
                return Err("command requires a nonempty name and executable".into());
            }
            let argv = argv[1..].iter().map(|arg| (*arg).to_string()).collect();
            if commands.insert((*name).into(), argv).is_some() {
                return Err(format!("duplicate command `{name}`"));
            }
            continue;
        }
        if !settings.insert(name(node)) {
            return Err(format!("duplicate node `{}`", name(node)));
        }
        match name(node) {
            "locker" => locker = Some(node),
            "lock-unit" => {
                config.commands.locker = Some(Locker::NotifyUnit(string_argument(node)?.into()));
            }
            "lock-timeout" => {
                config.commands.lock_timeout_seconds = seconds(node, string_argument(node)?, false)?
            }
            "retry" => {
                config.timeouts.retry_seconds = seconds(node, string_argument(node)?, false)?
            }
            "idle-hint" => {
                config.session.idle_hint_seconds = seconds(node, string_argument(node)?, true)?
            }
            setting => return Err(format!("unknown general setting `{setting}`")),
        }
    }
    if let Some(locker) = locker {
        if settings.contains("lock-unit") {
            return Err("`locker` and `lock-unit` cannot both be set".into());
        }
        config.commands.locker = Some(Locker::Command(command(locker, &commands)?));
    }
    Ok(commands)
}

fn parse_activity(activity: &mut ActivityConfig, nodes: &[KdlNode]) -> Result<(), String> {
    let mut settings = BTreeSet::new();
    for node in nodes {
        let name = name(node);
        if name == "app" {
            parse_app_rule(activity, node)?;
            continue;
        }
        if !settings.insert(name) {
            return Err(format!("duplicate node `{name}`"));
        }
        match name {
            "poll" => activity.poll_seconds = seconds(node, string_argument(node)?, false)?,
            "audio" => activity.audio = bool_argument(node)?,
            "recording" => activity.recording = bool_argument(node)?,
            "media" => activity.media = bool_argument(node)?,
            "audio-scope" => activity.audio_scope = scope(node)?,
            "recording-scope" => activity.recording_scope = scope(node)?,
            "media-scope" => activity.media_scope = scope(node)?,
            "fullscreen" => {
                activity.fullscreen = match string_argument(node)? {
                    "disabled" => Fullscreen::Disabled,
                    "geometry" => Fullscreen::Geometry,
                    value => return Err(format!("unknown fullscreen mode `{value}`")),
                };
            }
            _ => return Err(format!("unknown activity setting `{name}`")),
        }
    }
    Ok(())
}

fn parse_app_rule(activity: &mut ActivityConfig, node: &KdlNode) -> Result<(), String> {
    let selectors = positional_entries(node)?;
    if selectors.is_empty() {
        return Err("`app` requires at least one selector".into());
    }
    let Some([inhibit]) = node.children().map(KdlDocument::nodes) else {
        return Err("`app` requires exactly one `inhibit` node".into());
    };
    if name(inhibit) != "inhibit" {
        return Err(format!("unknown app setting `{}`", name(inhibit)));
    }
    let scope = scope(inhibit)?;
    if scope.is_empty() {
        return Err("`inhibit` requires at least one action".into());
    }
    for entry in selectors {
        let selector = entry
            .value()
            .as_string()
            .filter(|s| !s.is_empty())
            .ok_or("app selectors must be nonempty strings")?;
        if activity
            .app_rules
            .insert(selector.to_ascii_lowercase(), scope.clone())
            .is_some()
        {
            return Err(format!("duplicate app selector `{selector}`"));
        }
    }
    Ok(())
}

fn parse_action(
    config: &mut Config,
    node: &KdlNode,
    commands: &CommandsByName,
) -> Result<(), String> {
    let action = action(name(node))?;
    config.timeouts.set(action, action_timeout(node)?);
    if let Some(children) = node.children() {
        if action == Action::Lock {
            return Err("`lock` does not support a block".into());
        }
        for (setting, child) in unique_nodes(children.nodes())? {
            match (action, setting) {
                (Action::Display, "run") => config.commands.display_off = command(child, commands)?,
                (Action::Display, "resume") => {
                    config.commands.display_on = command(child, commands)?
                }
                (Action::Suspend, "run") => config.commands.suspend = command(child, commands)?,
                _ => return Err(format!("`{}` does not support `{setting}`", name(node))),
            }
        }
    }
    Ok(())
}

fn parse_step(node: &KdlNode, commands: &CommandsByName) -> Result<IdleStep, String> {
    let invalid = || "expected a step name and exactly one string `at` property".to_string();
    let [first, second] = node.entries() else {
        return Err(invalid());
    };
    let (selector, at) = if first.name().is_none() {
        (first, second)
    } else {
        (second, first)
    };
    if node.ty().is_some() || selector.name().is_some() || selector.ty().is_some() {
        return Err(invalid());
    }
    let name = selector
        .value()
        .as_string()
        .ok_or_else(invalid)?
        .to_string();
    let at_seconds = seconds(node, at_value(at).ok_or_else(invalid)?, true)?;
    let children = node
        .children()
        .ok_or("step requires a block with a `run` command")?;
    let mut children = unique_nodes(children.nodes())?;
    let run = command(
        children
            .remove("run")
            .ok_or("step requires a `run` command")?,
        commands,
    )?;
    let resume = children
        .remove("resume")
        .map(|node| command(node, commands))
        .transpose()?;
    if let Some((setting, _)) = children.first_key_value() {
        return Err(format!("unknown step setting `{setting}`"));
    }
    Ok(IdleStep {
        name,
        at_seconds,
        run,
        resume,
    })
}

fn power_timeouts(section: &KdlNode) -> Result<BTreeMap<Action, u64>, String> {
    unique_nodes(block(section)?)?
        .into_iter()
        .map(|(action_name, node)| {
            if node.children().is_some() {
                return Err(format!(
                    "`{}` only overrides action timeouts",
                    name(section)
                ));
            }
            Ok((action(action_name)?, action_timeout(node)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{Action, Config, Fullscreen, Locker, PowerSource, Timeouts};

    const EXPLICIT_GENERAL: &str = r#"
        general {
            lock-unit "example-lock.service"
            command "test-action" "true"
        }
    "#;
    const DISPLAY_COMMANDS: &str =
        r#"screen-off at="off" { run "test-action"; resume "test-action"; }"#;
    const SUSPEND_COMMAND: &str = r#"suspend at="off" { run "test-action"; }"#;

    #[test]
    fn requires_an_explicit_locker_even_when_automatic_lock_is_off() {
        for source in ["", r#"general {}"#, r#"lock at="off""#] {
            let error = Config::parse(source).unwrap_err();
            assert!(
                error.contains("must specify a `locker` or `lock-unit`"),
                "{error}"
            );
        }
        let config = Config::parse(&format!(
            "{EXPLICIT_GENERAL}{DISPLAY_COMMANDS}\n{SUSPEND_COMMAND}\nlock at=\"off\""
        ))
        .unwrap();
        assert!(matches!(
            config.commands.locker,
            Some(Locker::NotifyUnit(unit)) if unit == "example-lock.service"
        ));
        assert_eq!(config.timeouts.lock_seconds, 0);
        assert!(Config::default().commands.locker.is_none());
        assert!(Config::default().validate().is_err());
    }

    #[test]
    fn accepts_automatic_display_or_an_explicit_pair_and_requires_suspend_command() {
        let automatic = Config::parse(&format!(
            "{EXPLICIT_GENERAL}screen-off at=\"off\"\n{SUSPEND_COMMAND}"
        ))
        .unwrap();
        assert!(automatic.commands.display_off.is_empty());
        assert!(automatic.commands.display_on.is_empty());
        for (actions, expected) in [
            (
                r#"screen-off at="off" { run "test-action"; }"#,
                "`screen-off` must set both",
            ),
            (
                r#"screen-off at="off" { resume "test-action"; }"#,
                "`screen-off` must set both",
            ),
            (DISPLAY_COMMANDS, "`suspend` `run`"),
        ] {
            let error = Config::parse(&format!("{EXPLICIT_GENERAL}{actions}")).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        let config = Config::parse(&format!(
            "{EXPLICIT_GENERAL}{DISPLAY_COMMANDS}\n{SUSPEND_COMMAND}"
        ))
        .unwrap();
        assert_eq!(config.commands.display_off, ["true"]);
        assert_eq!(config.commands.display_on, ["true"]);
        assert_eq!(config.commands.suspend, ["true"]);
    }

    #[test]
    fn named_steps_resolve_commands_and_preserve_declaration_order() {
        let config = Config::parse(
            r#"
            step "second alphabetically" at="4m" {
                run "dim"
                resume "restore"
            }
            general {
                lock-unit "example-lock.service"
                command "dim" "brightness-helper" "set" "30%"
                command "restore" "brightness-helper" "restore"
            }
            screen-off at="off" { run "dim"; resume "restore"; }
            suspend at="off" { run "dim"; }
            step "first alphabetically" at="off" { run "dim"; }
            "#,
        )
        .unwrap();
        let [first, second] = config.steps.as_slice() else {
            panic!("expected exactly two steps");
        };
        assert_eq!(first.name, "second alphabetically");
        assert_eq!(first.at_seconds, 240);
        assert_eq!(first.run, ["brightness-helper", "set", "30%"]);
        assert_eq!(
            first.resume.as_deref().unwrap(),
            ["brightness-helper", "restore"]
        );
        assert_eq!(second.name, "first alphabetically");
        assert_eq!(second.at_seconds, 0);
        assert!(second.resume.is_none());
    }

    #[test]
    fn rejects_invalid_named_steps() {
        for (source, expected) in [
            (r#"step "" at="1m" { run "cmd"; }"#, "must be nonempty"),
            (r#"step "a" { run "cmd"; }"#, "step name and exactly one"),
            (
                r#"step "a" at=60 { run "cmd"; }"#,
                "step name and exactly one",
            ),
            (
                r#"step "a" at="1m" at="2m" { run "cmd"; }"#,
                "step name and exactly one",
            ),
            (r#"step "a" at="1m""#, "requires a block"),
            (r#"step "a" at="1m" { resume "cmd"; }"#, "requires a `run`"),
            (r#"step "a" at="1m" { run "missing"; }"#, "unknown command"),
            (
                r#"step "a" at="1m" { run "cmd"; resume "missing"; }"#,
                "unknown command",
            ),
            (
                r#"step "a" at="1m" { run "cmd"; run "cmd"; }"#,
                "duplicate node",
            ),
            (
                r#"step "a" at="1m" { run "cmd"; typo "cmd"; }"#,
                "unknown step setting",
            ),
            (
                r#"step "a" at="1m" { run "cmd"; }; step "a" at="off" { run "cmd"; }"#,
                "duplicate step",
            ),
        ] {
            let error = Config::parse(&format!(
                "general {{ lock-unit \"example-lock.service\"; command \"cmd\" \"echo\"; }}\n{source}"
            ))
            .unwrap_err();
            assert!(error.contains(expected), "{source}: {error}");
        }
    }

    #[test]
    fn mpris_lock_inhibition_requires_an_explicit_scope() {
        let config = format!("{EXPLICIT_GENERAL}{DISPLAY_COMMANDS}\n{SUSPEND_COMMAND}");
        let default = Config::parse(&config).unwrap().activity;
        assert!(default.media);
        assert_eq!(default.media_scope, [Action::Display, Action::Suspend]);
        assert_eq!(default.audio_scope, crate::ACTIONS);
        assert_eq!(default.recording_scope, crate::ACTIONS);

        let enabled = Config::parse(&format!(
            "{config}\nactivity {{ media-scope \"screen-off\" \"lock\" \"suspend\"; }}"
        ))
        .unwrap();
        assert_eq!(enabled.activity.media_scope, crate::ACTIONS);
    }

    #[test]
    fn app_selectors_match_exactly_and_fold_ascii_case() {
        let activity_source = r#"
            activity {
                app "spotify" "com.spotify.Client" { inhibit "suspend"; }
                recording #false
                app "MÉdia" { inhibit "screen-off" "lock"; }
            }
            "#;
        let config = Config::parse(&format!(
            "{EXPLICIT_GENERAL}{DISPLAY_COMMANDS}\n{SUSPEND_COMMAND}{activity_source}"
        ))
        .unwrap();
        let activity = config.activity;
        for alias in ["Spotify", "COM.SPOTIFY.CLIENT"] {
            assert_eq!(
                activity.app_scope(alias),
                Some([Action::Suspend].as_slice())
            );
        }
        assert_eq!(
            activity.app_scope("mÉDIA"),
            Some([Action::Display, Action::Lock].as_slice())
        );
        for unmatched in ["spotify.helper", " spotify", "Spotify ", "média"] {
            assert_eq!(activity.app_scope(unmatched), None);
        }
        assert_eq!(activity.app_scopes().count(), 3);
        assert!(!activity.recording);
        assert_eq!(Config::default().activity.app_scopes().count(), 0);
    }

    #[test]
    fn rejects_invalid_app_rules() {
        for (rule, expected) in [
            (r#"app { inhibit "lock"; }"#, "at least one selector"),
            (r#"app "" { inhibit "lock"; }"#, "nonempty strings"),
            (r#"app 5 { inhibit "lock"; }"#, "nonempty strings"),
            (r#"app id="spotify" { inhibit "lock"; }"#, "plain arguments"),
            (r#"app "spotify""#, "exactly one `inhibit`"),
            (r#"app "spotify" {}"#, "exactly one `inhibit`"),
            (r#"app "spotify" { lock "lock"; }"#, "unknown app setting"),
            (r#"app "spotify" { inhibit; }"#, "at least one action"),
            (r#"app "spotify" { inhibit "typo"; }"#, "unknown action"),
            (
                r#"app "spotify" { inhibit "lock" "lock"; }"#,
                "duplicate action",
            ),
            (
                r#"app "spotify" { inhibit "lock"; inhibit "suspend"; }"#,
                "exactly one `inhibit`",
            ),
            (
                r#"app "spotify" "SPOTIFY" { inhibit "lock"; }"#,
                "duplicate app selector",
            ),
            (
                r#"app "spotify" { inhibit "lock"; }; app "Spotify" { inhibit "suspend"; }"#,
                "duplicate app selector",
            ),
        ] {
            let error = Config::parse(&format!("activity {{ {rule}; }}")).unwrap_err();
            assert!(error.contains(expected), "{rule}: {error}");
        }
    }

    #[test]
    fn resolves_named_commands_and_inherits_each_power_timeout() {
        let config = Config::parse(
            r#"
            screen-off at="8m" {
                run "monitors-off"
                resume "monitors-on"
            }
            suspend at="off" { run "sleep"; }
            on-ac { suspend at="45m"; }
            on-battery {
                screen-off at="off"
                lock at="3m"
            }
            general {
                locker "safe-locker"
                command "safe-locker" "/path/to/my locker" "--wait" "spaced value" ""
                command "sleep" "systemctl" "suspend"
                command "monitors-on" "monitors" "on"
                command "monitors-off" "monitors" "off"
                lock-timeout "12s"
                retry "1m"
                idle-hint "4m"
            }
            activity {
                poll "3s"
                fullscreen "geometry"
                recording #false
                audio-scope "suspend"
                recording-scope
            }
            "#,
        )
        .unwrap();
        let Some(Locker::Command(argv)) = config.commands.locker.as_ref() else {
            panic!("expected a command locker");
        };
        assert_eq!(argv, &["/path/to/my locker", "--wait", "spaced value", ""]);
        assert_eq!(config.commands.display_off, ["monitors", "off"]);
        assert_eq!(config.commands.display_on, ["monitors", "on"]);
        assert_eq!(config.commands.suspend, ["systemctl", "suspend"]);
        assert_eq!(config.commands.lock_timeout_seconds, 12);
        assert_eq!(config.session.idle_hint_seconds, 240);
        assert_eq!(config.activity.poll_seconds, 3);
        assert_eq!(config.activity.fullscreen, Fullscreen::Geometry);
        assert!(!config.activity.recording);
        assert_eq!(config.activity.audio_scope, [Action::Suspend]);
        assert!(config.activity.recording_scope.is_empty());
        let base = Timeouts {
            display_seconds: 480,
            lock_seconds: 1200,
            suspend_seconds: 0,
            retry_seconds: 60,
        };
        assert!(config.has_power_overrides());
        assert_eq!(config.timeouts_for(PowerSource::Unknown), base);
        assert_eq!(
            config.timeouts_for(PowerSource::Ac),
            Timeouts {
                suspend_seconds: 2700,
                ..base
            }
        );
        assert_eq!(
            config.timeouts_for(PowerSource::Battery),
            Timeouts {
                display_seconds: 0,
                lock_seconds: 180,
                ..base
            }
        );
    }

    #[test]
    fn rejects_malformed_settings_and_unknown_commands() {
        for (text, expected) in [
            (r#"activity { poll "61s"; }"#, "between 1s and 60s"),
            (r#"activity { poll "off"; }"#, "duration"),
            (r#"activity { audio "false"; }"#, "#true or #false"),
            (
                r#"activity { audio #true; audio #false; }"#,
                "duplicate node",
            ),
            (
                r#"activity { media-scope "lock" "lock"; }"#,
                "duplicate action",
            ),
            (
                r#"activity { screen-off "2m"; }"#,
                "unknown activity setting",
            ),
            (r#"general { lock-timeout "61s"; }"#, "between 1s and 60s"),
            (r#"general { retry "0s"; }"#, "duration"),
            (r#"general { command "x" ""; }"#, "nonempty"),
            (r#"general { command "x"; }"#, "executable"),
            (r#"general { command "x" "echo" 10; }"#, "must be strings"),
            (
                r#"general { command "x" "echo"; command "x" "true"; }"#,
                "duplicate command",
            ),
            (
                r#"general { locker "x"; lock-unit "foo.service"; }"#,
                "cannot both be set",
            ),
            (
                r#"general { lock-unit "-option.service"; }"#,
                "systemd notify service",
            ),
            (r#"general { locker "missing"; }"#, "unknown command"),
            (r#"lock at=42"#, "string `at`"),
            (r#"lock at="2m" at="3m""#, "one string"),
            (r#"lock at="2m" extra="3m""#, "one string"),
            (r#"lock at="2m"; lock at="3m""#, "duplicate node"),
            (r#"(custom)lock at="2m""#, "one string"),
            (r#"lock at="2m" { run "x"; }"#, "does not support a block"),
            (
                r#"screen-off at="2m" { resume "missing"; }"#,
                "unknown command",
            ),
            (r#"suspend at="2m" { resume "x"; }"#, "does not support"),
            (
                r#"on-ac { suspend at="2m" { run "x"; }; }"#,
                "only overrides action timeouts",
            ),
            (
                r#"on-battery { suspend at="2m"; suspend at="3m"; }"#,
                "duplicate node",
            ),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
        assert!(
            !Config::parse(&format!(
                "{EXPLICIT_GENERAL}{DISPLAY_COMMANDS}\n{SUSPEND_COMMAND}\non-battery {{}}"
            ))
            .unwrap()
            .has_power_overrides()
        );
    }

    #[test]
    fn reports_kdl_v2_syntax_errors_with_a_location() {
        let error =
            Config::parse("// comment with accent é\nactivity { audio #bogus; }").unwrap_err();
        assert!(error.contains("KDL syntax error on line 2"), "{error}");
        assert!(!error.contains("comment with accent"));
        assert!(Config::parse("[activity]\naudio = false").is_err());
    }
}
