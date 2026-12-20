//! Desktop plans are data. Only the operations below can cross into the session.
use crate::{
    Result,
    inference::Model,
    tools::{self, Action, Playback},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub type Plan = VecDeque<Step>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    op: String,
    #[serde(default)]
    app: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    text: String,
}

const OPS: &[&str] = &[
    "open",
    "folder",
    "close",
    "minimize",
    "toggle_maximize",
    "controls",
    "click",
    "fill",
    "volume",
    "brightness",
    "workspace",
    "mute",
    "unmute",
    "play",
    "pause",
    "next",
    "previous",
    "wifi_on",
    "wifi_off",
    "bluetooth_on",
    "bluetooth_off",
    "timer",
];

fn arguments(op: &str) -> Option<&'static [&'static str]> {
    match op {
        "open" | "controls" | "folder" | "close" | "minimize" | "toggle_maximize" => Some(&["app"]),
        "click" => Some(&["app", "label"]),
        "fill" => Some(&["app", "label", "text"]),
        "timer" => Some(&["label", "text"]),
        "volume" | "workspace" | "brightness" => Some(&["text"]),
        op if OPS.contains(&op) => Some(&[]),
        _ => None,
    }
}

impl Step {
    fn validate(&self) -> Result<()> {
        let fields = arguments(&self.op).ok_or("Unknown desktop operation")?;
        let required = ["app", "label", "text"].map(|field| fields.contains(&field));
        for ((value, limit), needed) in [(&self.app, 180), (&self.label, 160), (&self.text, 1024)]
            .into_iter()
            .zip(required)
        {
            if value.len() > limit
                || value.chars().any(char::is_control)
                || (if needed {
                    value.trim().is_empty()
                } else {
                    !value.is_empty()
                })
            {
                return Err(format!("Invalid arguments for {}", self.op).into());
            }
        }
        let range = match self.op.as_str() {
            "volume" => 0..=100,
            "brightness" => 1..=100,
            "workspace" => 1..=1000,
            "timer" => 1..=86400,
            _ => return Ok(()),
        };
        if !range.contains(&self.text.parse::<u32>()?) {
            return Err(format!("{} must be in {range:?}", self.op).into());
        }
        Ok(())
    }

    pub async fn prepare(self) -> Result<Action> {
        self.validate()?;
        Ok(match self.op.as_str() {
            "open" => Action::Open {
                desktop_id: bridge(&json!(self)).await?,
            },
            "volume" => Action::SetVolume {
                percent: self.text.parse()?,
            },
            "workspace" => Action::Switch {
                workspace: self.text.parse()?,
            },
            "timer" => Action::Timer {
                seconds: self.text.parse()?,
                label: self.label,
            },
            "wifi_on" | "wifi_off" => Action::WifiRadio {
                enabled: self.op == "wifi_on",
            },
            "bluetooth_on" | "bluetooth_off" => Action::BluetoothPower {
                enabled: self.op == "bluetooth_on",
            },
            "play" | "pause" | "next" | "previous" => Action::Playback {
                operation: serde_json::from_value::<Playback>(json!(self.op))?,
            },
            _ => {
                let identity = if matches!(
                    self.op.as_str(),
                    "folder" | "click" | "fill" | "close" | "minimize" | "toggle_maximize"
                ) {
                    Some(serde_json::from_str(&bridge(&json!(self)).await?)?)
                } else {
                    None
                };
                Action::Desktop {
                    step: self,
                    identity,
                }
            }
        })
    }

    pub fn preview(&self, identity: &Option<Value>) -> String {
        match self.op.as_str() {
            "folder" => format!(
                "Open {} in {}.",
                identity.as_ref().unwrap_or(&Value::Null)["path"],
                identity.as_ref().unwrap_or(&Value::Null)["id"]
            ),
            "close" | "minimize" | "toggle_maximize" => {
                let verb = match self.op.as_str() {
                    "close" => "Request close",
                    "minimize" => "Minimize",
                    _ => "Toggle maximize",
                };
                format!(
                    "{verb} for {} in {:?}.",
                    identity.as_ref().map(|v| &v[2]).unwrap_or(&Value::Null),
                    self.app
                )
            }
            "controls" => format!("List accessible buttons and field names in {:?}.", self.app),
            "click" | "fill" => {
                let target = format!(
                    "{:?} in {:?} (window {})",
                    self.label,
                    self.app,
                    identity.as_ref().map(|id| &id[2]).unwrap_or(&Value::Null)
                );
                if self.op == "click" {
                    format!("Click {target}.")
                } else {
                    format!("Replace the contents of {target} with {:?}.", self.text)
                }
            }
            "brightness" => format!("Set screen brightness to {}%.", self.text),
            _ => format!("{} default audio output.", self.op),
        }
    }

    pub async fn execute(&self, identity: Option<Value>) -> Result<String> {
        match self.op.as_str() {
            "brightness" => {
                tools::command("brightnessctl", &["set", &format!("{}%", self.text)]).await?;
                Ok(format!("Brightness set to {}%.", self.text))
            }
            "mute" | "unmute" => {
                tools::command(
                    "wpctl",
                    &[
                        "set-mute",
                        "@DEFAULT_AUDIO_SINK@",
                        if self.op == "mute" { "1" } else { "0" },
                    ],
                )
                .await?;
                Ok(if self.op == "mute" {
                    "Audio muted."
                } else {
                    "Audio unmuted."
                }
                .into())
            }
            "folder" => {
                let current: Value = serde_json::from_str(&bridge(&json!(self)).await?)?;
                if identity.as_ref() != Some(&current) {
                    return Err("The folder or file manager changed after approval.".into());
                }
                let path = current["path"].as_str().ok_or("Missing folder")?;
                let app = current["id"].as_str().ok_or("Missing file manager")?;
                let uri = reqwest::Url::from_directory_path(path)
                    .map_err(|_| "Expected an absolute folder path")?;
                tools::launch_app(app, Some(&uri)).await?;
                Ok(format!("Opened {path}"))
            }
            "controls" => bridge(&json!(self)).await,
            "click" | "fill" | "close" | "minimize" | "toggle_maximize" => {
                let mut req = json!(self);
                req["identity"] = identity.ok_or("No approved control")?;
                bridge(&req).await
            }
            _ => Err("Unsupported desktop operation".into()),
        }
    }
}

pub async fn installed_apps(query: &str) -> Result<String> {
    bridge(&json!({"op":"apps","app":query})).await
}

pub(crate) async fn bridge(req: &Value) -> Result<String> {
    let bytes = tools::run(
        "/usr/bin/python3",
        &["-I", "-c", include_str!("../scripts/desktop.py")],
        Some(serde_json::to_vec(req)?),
        32768,
    )
    .await?;
    Ok(String::from_utf8(bytes)?.trim().to_owned())
}

fn simple(input: &str) -> Option<Step> {
    let s = input
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase();
    let s = s.strip_prefix("please ").unwrap_or(&s);
    let mut step = Step {
        op: String::new(),
        app: String::new(),
        label: String::new(),
        text: String::new(),
    };
    for (prefix, op) in [
        ("open ", "open"),
        ("launch ", "open"),
        ("start ", "open"),
        ("close ", "close"),
        ("minimize ", "minimize"),
        ("minimise ", "minimize"),
        ("toggle maximize for ", "toggle_maximize"),
        ("list controls in ", "controls"),
        ("click ", "click"),
        ("set volume to ", "volume"),
        ("set the volume to ", "volume"),
        ("volume ", "volume"),
        ("set brightness to ", "brightness"),
        ("switch to workspace ", "workspace"),
        ("workspace ", "workspace"),
    ] {
        if let Some(value) = s.strip_prefix(prefix) {
            step.op = op.into();
            match op {
                "open" | "controls" | "close" | "minimize" | "toggle_maximize" => {
                    let name = value.strip_prefix("the ").unwrap_or(value);
                    let name = name.strip_prefix("my ").unwrap_or(name);
                    let folder = name.strip_suffix(" folder").unwrap_or(name);
                    if op == "open"
                        && matches!(
                            folder,
                            "downloads"
                                | "documents"
                                | "music"
                                | "pictures"
                                | "videos"
                                | "desktop"
                                | "home"
                                | "home directory"
                        )
                    {
                        step.op = "folder".into();
                    }
                    if op == "open" && (name.starts_with("timer ") || name.starts_with("a timer "))
                    {
                        return None;
                    }
                    step.app = name.into();
                }
                "click" => {
                    let (label, app) = value.rsplit_once(" in ")?;
                    step.label = label.into();
                    step.app = app.into();
                }
                _ => {
                    step.text = value
                        .trim_end_matches('%')
                        .trim_end_matches(" percent")
                        .trim()
                        .parse::<u32>()
                        .ok()?
                        .to_string()
                }
            }
            return Some(step);
        }
    }
    step.op = match s {
        "mute" | "mute audio" => "mute",
        "unmute" | "unmute audio" => "unmute",
        "play" | "play music" | "resume playback" => "play",
        "pause" | "pause music" | "pause playback" => "pause",
        "next track" => "next",
        "previous track" => "previous",
        "turn on wifi" | "turn on wi-fi" => "wifi_on",
        "turn off wifi" | "turn off wi-fi" => "wifi_off",
        "turn on bluetooth" => "bluetooth_on",
        "turn off bluetooth" => "bluetooth_off",
        _ => return None,
    }
    .into();
    Some(step)
}

pub fn requested(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    let mut task = lower.as_str();
    for prefix in ["can you ", "could you ", "please "] {
        task = task.strip_prefix(prefix).unwrap_or(task);
    }
    [
        "set ",
        "raise ",
        "lower ",
        "put ",
        "make ",
        "turn ",
        "change ",
        "adjust ",
        "increase ",
        "decrease ",
        "dim ",
        "bring ",
        "switch ",
        "move ",
        "remind ",
        "start ",
        "launch ",
        "close ",
        "minimize ",
        "open ",
        "press ",
        "click ",
        "type ",
        "play ",
        "pause ",
        "resume ",
        "skip ",
        "mute ",
        "unmute ",
        "fill ",
        "calculate ",
    ]
    .iter()
    .any(|p| task.starts_with(p))
        && !candidates(task).is_empty()
}

pub fn direct(input: &str) -> Option<Plan> {
    // Split only the instruction. Preserve the field value exactly, including "and".
    if input.to_ascii_lowercase().starts_with("fill ") {
        let lower = input.to_ascii_lowercase();
        let at = lower[5..].find(" with ")? + 5;
        let (label, app) = lower[5..at].rsplit_once(" in ")?;
        return Some(VecDeque::from([Step {
            op: "fill".into(),
            app: app.into(),
            label: label.into(),
            text: input[at + 6..].into(),
        }]));
    }
    let normalized = input
        .to_ascii_lowercase()
        .replace(" and then ", " then ")
        .replace(" and ", " then ");
    normalized.split(" then ").map(simple).collect()
}

pub fn validate(plan: &Plan) -> Result<()> {
    if plan.is_empty() || plan.len() > 12 {
        return Err("Specify a desktop task with 1–12 supported steps.".into());
    }
    for step in plan {
        step.validate()?;
    }
    Ok(())
}

// Keep unrelated operations out of constrained generation, especially for small models.
fn candidates(task: &str) -> Vec<&'static str> {
    let task = task.to_ascii_lowercase();
    let words: Vec<_> = task.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let mentions = |terms: &[&str]| terms.iter().any(|term| words.contains(term));
    OPS.iter()
        .copied()
        .filter(|op| match *op {
            "volume" | "mute" | "unmute" => mentions(&[
                "sound", "volume", "audio", "louder", "quieter", "mute", "unmute", "speaker",
                "speakers",
            ]),
            "brightness" => mentions(&["brightness", "dim", "brighter", "dimmer", "backlight"]),
            "workspace" => mentions(&["workspace", "desktop", "workspaces"]),
            "timer" => mentions(&["remind", "timer", "reminder", "alert", "countdown"]),
            "play" | "pause" | "previous" | "next" => mentions(&[
                "play", "pause", "resume", "track", "song", "media", "music", "playback", "skip",
            ]),
            "wifi_on" | "wifi_off" => mentions(&["wifi", "wireless"]) || task.contains("wi-fi"),
            "bluetooth_on" | "bluetooth_off" => mentions(&["bluetooth"]),
            "open" => mentions(&["launch", "open", "start", "run"]),
            "folder" => mentions(&["downloads", "documents", "pictures", "videos", "folder"]),
            "close" => mentions(&["close"]),
            "minimize" => mentions(&["minimize", "minimise"]),
            "toggle_maximize" => mentions(&["toggle"]) && mentions(&["maximize", "maximise"]),
            "controls" => mentions(&["controls", "buttons", "fields"]),
            "click" => mentions(&["click", "press", "tap", "select", "calculator", "calculate"]),
            "fill" => mentions(&["type", "fill", "enter", "write", "replace"]),
            _ => false,
        })
        .collect()
}

pub async fn plan(model: &Model, task: &str) -> Result<Plan> {
    let ops = candidates(task);
    if ops.is_empty() {
        return Err("Try opening an app, clicking a named control, setting a timer or adjusting audio, brightness or connectivity.".into());
    }
    let choices = ops.iter().map(|op| {
        let mut props = json!({"op":{"const":op}});
        let mut required = vec!["op"];
        for &field in arguments(op).unwrap() {
            props[field] = json!({"type":"string","minLength":1});
            required.push(field);
        }
        json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
    }).collect::<Vec<_>>();
    let schema = json!({"type":"object","properties":{"steps":{"type":"array","maxItems":12,
        "items":{"anyOf":choices}}},"required":["steps"],"additionalProperties":false});
    let instructions = format!(
        r#"Translate only explicit requests to operate the Linux desktop into ordered steps. Allowed op values: {ops:?}. Use the launcher name for open. folder takes a standard folder name in app. close and minimize take the exact app or window name in app. controls lists buttons in app. click uses app and exact button label. fill replaces a named field in app with text. Never fill credentials or payment details. Use digits in text for volume and brightness percentages, workspace number, or timer duration in seconds. Include a label for timers. Never add unrequested steps. For questions, unsupported or ambiguous tasks return empty steps.
Example: Set volume to 40% then mute -> {{"steps":[{{"op":"volume","text":"40"}},{{"op":"mute"}}]}}
Example: Remind me to walk in 2 minutes -> {{"steps":[{{"op":"timer","label":"walk","text":"120"}}]}}"#
    );
    let reply = model
        .complete(
            &[
                json!({"role":"system","content":instructions}),
                json!({"role":"user","content":task}),
            ],
            650,
            Some(schema),
            |_| {},
        )
        .await?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Response {
        steps: Plan,
    }
    let steps = serde_json::from_str::<Response>(&reply)?.steps;
    if steps.iter().any(|s| !ops.contains(&s.op.as_str())) {
        return Err("The model proposed an unrelated desktop operation.".into());
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_complete_instructions_only() {
        let plan = direct("Open Calculator and then click 1 in Calculator").unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[1].label, "1");
        assert!(direct("How do I mute audio?").is_none());
        assert!(direct("mute and explain how it works").is_none());
        assert!(direct("set volume to 20 or 30").is_none());
    }

    #[test]
    fn field_contents_are_preserved_and_timer_requests_cannot_change_volume() {
        let steps = direct("Fill Search in Editor with Salt and Pepper").unwrap();
        assert_eq!(steps[0].text, "Salt and Pepper");
        assert_eq!(
            candidates("Remind me to stretch in ten minutes"),
            vec!["timer"]
        );
    }

    #[test]
    fn validates_every_step_before_proposing_anything() {
        for task in [
            "mute then set volume to 101",
            "switch to workspace 0",
            "set brightness to 0",
        ] {
            assert!(validate(&direct(task).unwrap()).is_err());
        }
        for input in [
            json!({"op":"execute","text":"anything"}),
            json!({"op":"fill","app":"Browser","text":"value"}),
            json!({"op":"mute","text":"unused"}),
            json!({"op":"timer","text":"86401","label":"test"}),
            json!({"op":"click","app":"Editor","label":"Save\nCancel"}),
        ] {
            let step: Step = serde_json::from_value(input).unwrap();
            assert!(step.validate().is_err());
        }
        assert!(
            serde_json::from_value::<Action>(json!({"action":"desktop","step":{"op":"mute"}}))
                .is_err()
        );
    }
}
