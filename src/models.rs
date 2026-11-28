use serde::{Deserialize, Serialize};

/// Dependency levels as used by the BLFS book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Mandatory for the build.
    Required,
    /// Not explicitly required, but expected for full functionality.
    Recommended,
    /// Optional, extends the features of the build.
    Optional,
}

impl Level {
    pub const ALL: [Level; 3] = [Self::Required, Self::Recommended, Self::Optional];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Recommended => "recommended",
            Self::Optional => "optional",
        }
    }

    /// Parse a level from its lowercase name.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "required" => Some(Self::Required),
            "recommended" => Some(Self::Recommended),
            "optional" => Some(Self::Optional),
            _ => None,
        }
    }
}

/// A single dependency edge: `package` depends on `package` (target)
/// at `level`, optionally only at runtime and/or for a revision variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    /// Name (id) of the package this one depends on.
    pub package: String,
    /// Required / recommended / optional.
    pub level: Level,
    /// `true` when only needed at runtime, not for the build itself.
    pub runtime: bool,
    /// Revision variant scope (e.g. `sysv`, `systemd`); `None` = all variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Version of the dependency, resolved from the book's entity files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A package section of the book with its declared dependencies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    /// Package name (the `id` of its `<sect1>`).
    pub name: String,
    /// Version resolved from the `{name}-version` entity, if defined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Relative path of the source XML file.
    pub source: String,
    pub dependencies: Vec<Dependency>,
}

/// A node of a dependency tree (root = the queried package).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepNode {
    pub package: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Level of this edge relative to its parent (`None` for the root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(default)]
    pub runtime: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub children: Vec<DepNode>,
    /// `true` when the subtree was not expanded: the package is part of a
    /// dependency cycle, or was already expanded earlier in the tree.
    /// (Such nodes are leaves with no children.)
    #[serde(default)]
    pub is_cycle: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_parse_and_as_str_roundtrip() {
        for level in Level::ALL {
            assert_eq!(Level::parse(level.as_str()), Some(level));
        }
        assert_eq!(Level::parse("  RECOMMENDED "), Some(Level::Recommended));
        assert_eq!(Level::parse("Optional"), Some(Level::Optional));
        assert_eq!(Level::parse(""), None);
        assert_eq!(Level::parse("bogus"), None);
        assert_eq!(Level::parse("required-please"), None);
    }

    #[test]
    fn level_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&Level::Optional).unwrap(),
            "\"optional\""
        );
    }

    #[test]
    fn dependency_serde_roundtrip() {
        let dep = Dependency {
            package: "zlib".into(),
            level: Level::Required,
            runtime: true,
            revision: Some("sysv".into()),
            version: Some("1.3.1".into()),
        };
        let json = serde_json::to_string(&dep).unwrap();
        let back: Dependency = serde_json::from_str(&json).unwrap();
        assert_eq!(back.package, "zlib");
        assert_eq!(back.level, Level::Required);
        assert!(back.runtime);
        assert_eq!(back.revision.as_deref(), Some("sysv"));
        assert_eq!(back.version.as_deref(), Some("1.3.1"));
    }

    #[test]
    fn dependency_json_omits_none_fields() {
        let dep = Dependency {
            package: "a".into(),
            level: Level::Optional,
            runtime: false,
            revision: None,
            version: None,
        };
        let json = serde_json::to_string(&dep).unwrap();
        assert!(!json.contains("revision"));
        assert!(!json.contains("version"));
    }

    #[test]
    fn dep_node_deserializes_with_defaults() {
        let back: DepNode = serde_json::from_str(r#"{"package":"a","children":[]}"#).unwrap();
        assert_eq!(back.package, "a");
        assert!(back.version.is_none());
        assert!(back.level.is_none());
        assert!(!back.runtime);
        assert!(!back.is_cycle);
    }
}
