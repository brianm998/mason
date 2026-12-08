// SPDX-License-Identifier: GPL-3.0-or-later

//! Announcements (task 1706, decision 1826): the card a chat webhook gets when a build is
//! ready for testers, and when the owner made one public. No I/O: the daemon decides from
//! its events which `Trigger` (if any) applies, asks `decide` whether the train's switches
//! allow it, and posts the body this module builds.

/// What happened to a build that is worth a post.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// The build reached its private destinations (outcome `ready`).
    Ready,
    /// The build was recorded as public.
    Public,
}

impl Trigger {
    pub fn name(self) -> &'static str {
        match self {
            Trigger::Ready => "ready",
            Trigger::Public => "public",
        }
    }
}

/// The two switches of a train. Both are off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switch {
    pub ready: bool,
    pub public: bool,
}

/// The shape of the JSON body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// `{"text": ...}`: Slack and the Teams incoming webhooks.
    #[default]
    Text,
    /// `{"content": ...}`: Discord.
    Discord,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "text" | "slack" | "teams" => Some(Format::Text),
            "discord" => Some(Format::Discord),
            _ => None,
        }
    }
}

/// What a card says about a build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub project: String,
    pub train: String,
    pub version: String,
    pub build: u64,
    pub tag: String,
    pub destinations: Vec<String>,
    pub notes: String,
}

/// `Some(trigger)` only when the train's switch for it is on.
pub fn decide(sw: Switch, t: Option<Trigger>) -> Option<Trigger> {
    match t? {
        Trigger::Ready if sw.ready => Some(Trigger::Ready),
        Trigger::Public if sw.public => Some(Trigger::Public),
        _ => None,
    }
}

const NOTES_MAX: usize = 500;

/// The card's text.
pub fn text(t: Trigger, f: &Facts) -> String {
    let head = match t {
        Trigger::Ready => format!(
            "{} {} (build {}) is ready for testers",
            f.project, f.version, f.build
        ),
        Trigger::Public => format!(
            "{} {} (build {}) is now public",
            f.project, f.version, f.build
        ),
    };
    let mut s = format!("{head}\nTrain: {}  Tag: {}", f.train, f.tag);
    if !f.destinations.is_empty() {
        s.push_str(&format!("\nDestinations: {}", f.destinations.join(", ")));
    }
    let notes = f.notes.trim();
    if !notes.is_empty() {
        let cut: String = notes.chars().take(NOTES_MAX).collect();
        s.push_str("\nNotes: ");
        s.push_str(&cut);
        if notes.chars().count() > NOTES_MAX {
            s.push_str("...");
        }
    }
    s
}

/// The JSON body to post.
pub fn body(fmt: Format, t: Trigger, f: &Facts) -> String {
    let key = match fmt {
        Format::Text => "text",
        Format::Discord => "content",
    };
    format!("{{\"{key}\":{}}}", json_string(&text(t, f)))
}

fn json_string(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            project: "app".into(),
            train: "ios".into(),
            version: "1.2.0".into(),
            build: 7,
            tag: "v1.2.0-7".into(),
            destinations: vec!["testflight".into()],
            notes: "Fixed \"things\"\nand more".into(),
        }
    }

    #[test]
    fn switches_decide_and_default_off() {
        let on = Switch {
            ready: true,
            public: true,
        };
        assert_eq!(decide(on, Some(Trigger::Ready)), Some(Trigger::Ready));
        assert_eq!(decide(on, Some(Trigger::Public)), Some(Trigger::Public));
        assert_eq!(decide(on, None), None);
        for t in [Trigger::Ready, Trigger::Public] {
            assert_eq!(decide(Switch::default(), Some(t)), None);
        }
        let only_ready = Switch {
            ready: true,
            public: false,
        };
        assert_eq!(decide(only_ready, Some(Trigger::Public)), None);
    }

    #[test]
    fn the_body_is_json_in_the_chosen_shape() {
        let b = body(Format::Text, Trigger::Ready, &facts());
        assert!(b.starts_with("{\"text\":\"app 1.2.0 (build 7) is ready for testers\\n"));
        assert!(b.contains("Destinations: testflight"));
        assert!(b.contains("Fixed \\\"things\\\"\\nand more"));
        let d = body(Format::Discord, Trigger::Public, &facts());
        assert!(d.starts_with("{\"content\":\"app 1.2.0 (build 7) is now public"));
    }

    #[test]
    fn long_notes_are_cut() {
        let mut f = facts();
        f.notes = "x".repeat(2000);
        let t = text(Trigger::Ready, &f);
        assert!(t.len() < 700 && t.ends_with("..."));
    }

    #[test]
    fn formats_parse() {
        assert_eq!(Format::parse("discord"), Some(Format::Discord));
        assert_eq!(Format::parse("slack"), Some(Format::Text));
        assert_eq!(Format::parse("irc"), None);
    }
}
