use serde_json::Value;
use std::collections::BTreeSet;
use vigil_core::{ACTIONS, ActivityConfig, Inhibitor};

pub fn audio(objects: &Value, c: &ActivityConfig) -> Vec<Inhibitor> {
    let Some(objects) = objects.as_array() else {
        return vec![];
    };
    let mut linked = BTreeSet::new();
    for obj in objects {
        if obj["type"] == "PipeWire:Interface:Link" && obj["info"]["state"] == "active" {
            if let Some(n) = obj["info"]["input-node-id"].as_u64() {
                linked.insert(n);
            }
            if let Some(n) = obj["info"]["output-node-id"].as_u64() {
                linked.insert(n);
            }
        }
    }
    let mut result = Vec::new();
    for obj in objects {
        let info = &obj["info"];
        let p = &info["props"];
        if obj["type"] != "PipeWire:Interface:Node"
            || info["state"] != "running"
            || !linked.contains(&obj["id"].as_u64().unwrap_or(u64::MAX))
        {
            continue;
        }
        let class = p["media.class"].as_str().unwrap_or("");
        let recording = class == "Stream/Input/Audio";
        if !((class == "Stream/Output/Audio" && c.audio) || (recording && c.recording)) {
            continue;
        }
        if p["stream.monitor"] == true || p["stream.monitor"] == "true" {
            continue;
        }
        if [
            "application.name",
            "application.process.binary",
            "node.name",
        ]
        .iter()
        .any(|k| {
            p[*k]
                .as_str()
                .is_some_and(|v| ["speech-dispatcher-dummy", "sd_dummy"].contains(&v))
        }) {
            continue;
        }
        let muted = info["params"]["Props"]
            .as_array()
            .is_some_and(|v| v.iter().any(|v| v["mute"] == true));
        if muted && !recording {
            continue;
        }
        let name = p["application.name"]
            .as_str()
            .or(p["node.description"].as_str())
            .or(p["node.name"].as_str())
            .unwrap_or("Unknown audio app");
        result.push(Inhibitor {
            id: format!("pipewire:{}", obj["id"]),
            reason: format!(
                "{}: {name}",
                if recording { "Recording" } else { "Playback" }
            ),
            scope: if recording {
                c.recording_scope.clone()
            } else {
                [
                    "application.id",
                    "application.process.binary",
                    "application.name",
                ]
                .iter()
                .filter_map(|key| p[*key].as_str())
                .find_map(|selector| c.app_scope(selector))
                .unwrap_or(&c.audio_scope)
                .to_vec()
            },
        });
    }
    result
}
pub fn fullscreen(windows: &Value, workspaces: &Value, outputs: &Value) -> Vec<Inhibitor> {
    let mut result = Vec::new();
    let Some(windows) = windows.as_array() else {
        return result;
    };
    for w in windows {
        let ws = workspaces.as_array().and_then(|all| {
            all.iter()
                .find(|ws| ws["id"] == w["workspace_id"] && ws["is_active"] == true)
        });
        let Some(ws) = ws else { continue };
        let Some(out) = ws["output"].as_str().and_then(|o| outputs.get(o)) else {
            continue;
        };
        let l = &w["layout"];
        let size = &l["window_size"];
        let pos = &l["tile_pos_in_workspace_view"];
        // Niri snapshot IPC can omit positions even for the active fullscreen window.
        let at_origin = pos[0].as_f64().is_some_and(|x| x.abs() < 1.0)
            && pos[1].as_f64().is_some_and(|y| y.abs() < 1.0);
        let active_without_position =
            pos.is_null() && w["id"].is_u64() && ws["active_window_id"] == w["id"];
        let geometry = size[0].as_f64().is_some()
            && size[1].as_f64().is_some()
            && size[0].as_f64() == out["logical"]["width"].as_f64()
            && size[1].as_f64() == out["logical"]["height"].as_f64()
            && (at_origin || active_without_position);
        if w["is_fullscreen"].as_bool().unwrap_or(geometry) {
            result.push(Inhibitor {
                id: format!("fullscreen:{}", w["id"]),
                reason: format!(
                    "Fullscreen geometry: {}",
                    w["app_id"].as_str().unwrap_or("Unknown app")
                ),
                scope: ACTIONS.to_vec(),
            });
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vigil_core::{Action, Config};

    fn stream(state: &str, name: &str, muted: bool) -> Value {
        json!([{"id":1,"type":"PipeWire:Interface:Node","info":{"state":state,"props":{"media.class":"Stream/Output/Audio","application.name":name},"params":{"Props":[{"mute":muted}]}}},{"type":"PipeWire:Interface:Link","info":{"state":"active","input-node-id":2,"output-node-id":1}}])
    }
    #[test]
    fn stale_dummy_paused_muted_streams_do_not_inhibit() {
        let c = ActivityConfig::default();
        assert!(audio(&stream("suspended", "browser", false), &c).is_empty());
        assert!(audio(&stream("running", "speech-dispatcher-dummy", false), &c).is_empty());
        assert!(audio(&stream("running", "browser", true), &c).is_empty());
        assert_eq!(audio(&stream("running", "browser", false), &c).len(), 1);
    }
    #[test]
    fn firefox_dummy_streams_never_inhibit_but_real_playback_still_does() {
        let c = ActivityConfig::default();
        for dummy in ["speech-dispatcher-dummy", "sd_dummy"] {
            for key in [
                "application.name",
                "application.process.binary",
                "node.name",
            ] {
                let mut objects = stream("running", "Firefox", false);
                objects[0]["info"]["props"][key] = json!(dummy);
                assert!(audio(&objects, &c).is_empty());
                let mut real = stream("running", "Firefox", false);
                real[0]["id"] = json!(3);
                real[1]["info"]["output-node-id"] = json!(3);
                objects
                    .as_array_mut()
                    .unwrap()
                    .extend(real.as_array().unwrap().clone());
                let active = audio(&objects, &c);
                assert_eq!(active.len(), 1);
                assert_eq!(active[0].id, "pipewire:3");
                assert_eq!(active[0].scope, ACTIONS);
                objects[2]["info"]["state"] = json!("suspended");
                assert!(audio(&objects, &c).is_empty());
            }
        }
    }
    #[test]
    fn requires_active_link() {
        let mut v = stream("running", "browser", false);
        v[1]["info"]["state"] = json!("paused");
        assert!(audio(&v, &ActivityConfig::default()).is_empty());
    }

    #[test]
    fn pipewire_playback_uses_first_matched_app_property_and_excludes_recording() {
        let c = Config::parse(
            &[
                crate::TEST_ACTIONS_KDL,
                r#"
            activity {
                recording-scope "screen-off"
                app "com.example.Player" { inhibit "suspend"; }
                app "player-bin" { inhibit "lock"; }
                app "player" { inhibit "screen-off"; }
            }
            "#,
            ]
            .concat(),
        )
        .unwrap()
        .activity;
        let mut objects = stream("running", "Player", false);
        let props = &mut objects[0]["info"]["props"];
        props["application.id"] = json!("com.example.Player");
        props["application.process.binary"] = json!("player-bin");
        assert_eq!(audio(&objects, &c)[0].scope, [Action::Suspend]);

        objects[0]["info"]["props"]["application.id"] = json!("unmatched");
        assert_eq!(audio(&objects, &c)[0].scope, [Action::Lock]);

        objects[0]["info"]["props"]["application.process.binary"] = json!(null);
        assert_eq!(audio(&objects, &c)[0].scope, [Action::Display]);

        objects[0]["info"]["props"]["application.name"] = json!("unmatched");
        objects[0]["info"]["props"]["node.description"] = json!("player");
        assert_eq!(audio(&objects, &c)[0].scope, ACTIONS);

        objects[0]["info"]["props"]["application.id"] = json!("com.example.Player");
        objects[0]["info"]["props"]["media.class"] = json!("Stream/Input/Audio");
        assert_eq!(audio(&objects, &c)[0].scope, [Action::Display]);
    }
    #[test]
    fn fullscreen_must_be_visible_and_output_sized() {
        let w = json!([{"id":1,"workspace_id":2,"app_id":"game","layout":{"window_size":[1920,1080],"tile_pos_in_workspace_view":[0.0,0.0]}}]);
        let mut s = json!([{"id":2,"is_active":false,"output":"DP-1"}]);
        let o = json!({"DP-1":{"logical":{"width":1920,"height":1080}}});
        assert!(fullscreen(&w, &s, &o).is_empty());
        s[0]["is_active"] = json!(true);
        assert_eq!(fullscreen(&w, &s, &o).len(), 1);
    }
    #[test]
    fn missing_position_requires_active_window_and_valid_dimensions() {
        let mut w = json!([{"id":7,"workspace_id":2,"layout":{"window_size":[1920,1080],"tile_pos_in_workspace_view":null}}]);
        let mut s = json!([{"id":2,"is_active":true,"output":"DP-1","active_window_id":8}]);
        let o = json!({"DP-1":{"logical":{"width":1920,"height":1080}}});
        assert!(fullscreen(&w, &s, &o).is_empty());
        s[0]["active_window_id"] = json!(7);
        assert_eq!(fullscreen(&w, &s, &o).len(), 1);
        w[0]["layout"]["window_size"] = json!(null);
        assert!(fullscreen(&w, &s, &o).is_empty());
    }
}
