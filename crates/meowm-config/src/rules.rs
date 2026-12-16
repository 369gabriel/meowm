use regex_lite::Regex;
use serde::{Deserialize, Deserializer};

/// A regular expression from the config. Compares equal by its source text.
#[derive(Debug, Clone)]
pub struct Pattern(pub Regex);

impl Pattern {
    pub fn is_match(&self, s: &str) -> bool {
        self.0.is_match(s)
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

impl<'de> Deserialize<'de> for Pattern {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Regex::new(&s)
            .map(Pattern)
            .map_err(|e| serde::de::Error::custom(format!("invalid regex `{s}`: {e}")))
    }
}

/// Which windows a rule applies to. Every given pattern must match; an empty
/// match applies to all windows.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Match {
    pub app_id: Option<Pattern>,
    pub title: Option<Pattern>,
}

impl Match {
    pub fn matches(&self, app_id: Option<&str>, title: Option<&str>) -> bool {
        let ok = |pat: &Option<Pattern>, value: Option<&str>| {
            pat.as_ref().is_none_or(|p| p.is_match(value.unwrap_or("")))
        };
        ok(&self.app_id, app_id) && ok(&self.title, title)
    }
}

/// `[[rule]]`: settings applied to matching windows when they open.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowRule {
    #[serde(rename = "match")]
    pub matches: Match,
    /// Open floating (or force tiled with `false`).
    pub floating: Option<bool>,
    /// Open fullscreen.
    pub fullscreen: Option<bool>,
    /// Open on this workspace (1-based) of the focused monitor.
    pub workspace: Option<u8>,
    /// Initial `[width, height]` when floating.
    pub size: Option<[u32; 2]>,
    /// Open without taking focus.
    pub no_focus: Option<bool>,
}

/// The combined effect of every rule matching one window. Later rules win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResolvedRules {
    pub floating: Option<bool>,
    pub fullscreen: Option<bool>,
    pub workspace: Option<u8>,
    pub size: Option<[u32; 2]>,
    pub no_focus: Option<bool>,
}

pub fn resolve_rules(
    rules: &[WindowRule],
    app_id: Option<&str>,
    title: Option<&str>,
) -> ResolvedRules {
    let mut out = ResolvedRules::default();
    for rule in rules.iter().filter(|r| r.matches.matches(app_id, title)) {
        out.floating = rule.floating.or(out.floating);
        out.fullscreen = rule.fullscreen.or(out.fullscreen);
        out.workspace = rule.workspace.or(out.workspace);
        out.size = rule.size.or(out.size);
        out.no_focus = rule.no_focus.or(out.no_focus);
    }
    out
}
