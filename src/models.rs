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

/// User vs. root context of an installation step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Runs as the build user.
    #[default]
    User,
    /// Runs as root.
    Root,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Root => "root",
        }
    }
}

/// Kind of installation step, from the `<screen>` `remap` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    /// Preliminary work (patching, sed fixes).
    Pre,
    /// The main configure/build invocation (no `remap` attribute).
    Build,
    /// Test commands.
    Test,
    /// Documentation installation.
    Doc,
    /// Configuration commands from a "Configuration Information" section.
    Config,
}

impl StepKind {
    pub fn from_remap(remap: Option<&str>) -> Self {
        match remap {
            Some("pre") => Self::Pre,
            Some("test") => Self::Test,
            Some("doc") => Self::Doc,
            _ => Self::Build,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Build => "build",
            Self::Test => "test",
            Self::Doc => "doc",
            Self::Config => "config",
        }
    }
}

/// One installation command of a package, captured from
/// `<sect2 role="installation"><screen ...><userinput>...`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildStep {
    /// Revision scope of the `<screen>`; `None` = all revisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// User or root context (`role="root"` on the `<screen>`).
    #[serde(default)]
    pub role: Role,
    /// Step kind from the `remap` attribute (absent = `build`).
    pub kind: StepKind,
    /// The command text (multi-line, entities already resolved).
    pub command: String,
    /// `true` when the step contains a book placeholder (`<replaceable>`,
    /// e.g. `<username>`): it cannot be executed as-is and must be run
    /// manually after substituting a real value.
    #[serde(default)]
    pub manual: bool,
}

/// Where to get a package's source archive and how to verify it.
///
/// Sourced from the per-file book entities `{name}-download-http`,
/// `{name}-md5sum` and `{name}-size`. Any field may be missing (e.g. some
/// books, such as *Gaming Linux from Scratch*, define no checksums).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    /// Full URL of the source archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Expected MD5 checksum (32 hex digits). `None` when the book defines none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5sum: Option<String>,
    /// Basename of the archive (derived from the URL), e.g.
    /// `xorg-server-21.1.26.tar.xz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Human-readable size from the book (informational only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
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
    /// Installation commands from `<sect2 role="installation">`, in order.
    #[serde(default)]
    pub installation: Vec<BuildStep>,
    /// Source archive info (URL, md5sum, size) resolved from the book's entities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<Download>,
    /// Additional archives listed under the book's "Additional Downloads"
    /// section (e.g. optional documentation tarballs). They are downloaded
    /// alongside the main source archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_downloads: Vec<Download>,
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
    fn step_kind_roundtrip_and_parse() {
        assert_eq!(StepKind::from_remap(None), StepKind::Build);
        assert_eq!(StepKind::from_remap(Some("pre")), StepKind::Pre);
        assert_eq!(StepKind::from_remap(Some("test")), StepKind::Test);
        assert_eq!(StepKind::from_remap(Some("doc")), StepKind::Doc);
        assert_eq!(Role::User.as_str(), "user");
        assert_eq!(Role::Root.as_str(), "root");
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
