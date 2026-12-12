//! Offline policy manifest admission. Installation and authority belong to the host.
use nutype::nutype;
use serde::{Deserialize, Deserializer};
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound before JSON allocation. The worker reads one extra byte to detect overflow.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub(crate) const MAX_FILES: usize = 128;
const MAX_DEPENDENCIES: usize = 32;

/// Stable diagnostics. Never echo untrusted paths, keys or parser errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    /// Malformed input, duplicate fields, trailing data or unknown fields.
    Shape,
    /// A resource ceiling was exceeded.
    Limit,
    /// Unsupported manifest or input vocabulary.
    Version,
    /// Invalid unit, revision, namespace or entry point.
    Identity,
    /// Unsafe path, conflicting files or empty module list.
    Files,
    /// Invalid dependency pin or reference to self.
    Dependencies,
    /// Invalid target, pin, or conflict with the selected mode.
    Replacement,
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn unit_name(s: &str) -> bool {
    s.len() <= 128 && s.split('.').all(identifier)
}

/// A logical name only. The prefix says nothing about source trust.
#[nutype(validate(predicate = unit_name), derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord))]
pub struct UnitId(String);

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Add,
    Replace,
}

type Pins = BTreeMap<String, String>;

fn replacement<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Pins>, D::Error> {
    serde_with::rust::maps_duplicate_key_is_error::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireManifest {
    schema_version: u32,
    input_version: u32,
    unit_id: String,
    revision: String,
    namespace: String,
    entrypoint: String,
    modules: Vec<String>,
    data_files: Vec<String>,
    fixtures: Vec<String>,
    #[serde(deserialize_with = "serde_with::rust::maps_duplicate_key_is_error::deserialize")]
    dependency_digests: Pins,
    mode: Mode,
    #[serde(default, deserialize_with = "replacement")]
    replaces: Option<Pins>,
}

/// A validated request to replace a pinned unit. Approval remains external.
#[derive(Debug)]
pub struct Target {
    /// Exact logical target.
    pub id: UnitId,
    /// Expected content digest.
    pub digest: String,
}

/// Structurally checked declarations only. No files have been opened.
#[derive(Debug)]
pub struct Manifest {
    id: UnitId,
    target: Option<Target>,
    revision: String,
    namespace: String,
    modules: Vec<String>,
    data_files: Vec<String>,
    fixtures: Vec<String>,
    dependencies: Pins,
}

impl Manifest {
    /// Parse exactly one JSON object, without installing or evaluating it.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::Limit);
        }
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(ManifestError::Shape);
        }
        let mut parser = serde_json::Deserializer::from_slice(bytes);
        let wire: WireManifest = serde_path_to_error::deserialize(&mut parser).map_err(|error| {
            // Classify using the schema field only. Map keys may contain private text.
            match error.path().iter().next() {
                Some(serde_path_to_error::Segment::Map { key }) => match key.as_str() {
                    "dependency_digests" => ManifestError::Dependencies,
                    "replaces" | "mode" => ManifestError::Replacement,
                    "modules" | "data_files" | "fixtures" => ManifestError::Files,
                    _ => ManifestError::Shape,
                },
                _ => ManifestError::Shape,
            }
        })?;
        parser.end().map_err(|_error| ManifestError::Shape)?;
        wire.validate()
    }

    /// Logical name independent of the host installation source.
    pub fn id(&self) -> &UnitId {
        &self.id
    }

    /// Author-supplied revision label, separate from the content digest.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Module paths relative to the installation directory.
    pub fn modules(&self) -> &[String] {
        &self.modules
    }

    /// Unit-local JSON data paths.
    pub fn data_files(&self) -> &[String] {
        &self.data_files
    }

    /// Unit-local conformance cases.
    pub fn fixtures(&self) -> &[String] {
        &self.fixtures
    }

    /// Exact Rego package required for this unit's modules.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Modules, data and fixtures in declaration order.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.modules
            .iter()
            .chain(&self.data_files)
            .chain(&self.fixtures)
            .map(String::as_str)
    }

    /// Declared dependency digests, pending host resolution.
    pub fn dependencies(&self) -> &BTreeMap<String, String> {
        &self.dependencies
    }

    /// The requested replacement, if any.
    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }
}

fn validate_target(mode: Mode, replaces: Option<Pins>, own: &UnitId) -> Result<Option<Target>, ManifestError> {
    let mut fields = match (mode, replaces) {
        (Mode::Add, None) => return Ok(None),
        (Mode::Replace, Some(fields)) if fields.len() == 2 => fields,
        _ => return Err(ManifestError::Replacement),
    };
    let id = fields
        .remove("unit_id")
        .and_then(|raw| UnitId::try_new(raw).ok())
        .filter(|id| id != own)
        .ok_or(ManifestError::Replacement)?;
    let digest = fields
        .remove("digest")
        .filter(|value| digest(value))
        .ok_or(ManifestError::Replacement)?;
    Ok(Some(Target { id, digest }))
}

impl WireManifest {
    fn validate(self) -> Result<Manifest, ManifestError> {
        if self.schema_version != 1 || self.input_version != 1 {
            return Err(ManifestError::Version);
        }
        if !(1..=64).contains(&self.revision.len())
            || !self.revision.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || self.namespace.len() > 128
            || !self.namespace.strip_prefix("diapason.units.").is_some_and(identifier)
            || self.entrypoint != format!("data.{}.result", self.namespace)
        {
            return Err(ManifestError::Identity);
        }
        if self.dependency_digests.len() > MAX_DEPENDENCIES {
            return Err(ManifestError::Limit);
        }
        if !self
            .dependency_digests
            .iter()
            .all(|(name, pin)| name != &self.unit_id && unit_name(name) && digest(pin))
        {
            return Err(ManifestError::Dependencies);
        }
        self.validate_files()?;
        let id = UnitId::try_new(self.unit_id).map_err(|_error| ManifestError::Identity)?;
        let target = validate_target(self.mode, self.replaces, &id)?;
        Ok(Manifest {
            id,
            target,
            revision: self.revision,
            namespace: self.namespace,
            modules: self.modules,
            data_files: self.data_files,
            fixtures: self.fixtures,
            dependencies: self.dependency_digests,
        })
    }

    fn validate_files(&self) -> Result<(), ManifestError> {
        let mut seen = BTreeSet::from(["manifest.json"]);
        if self.modules.is_empty() {
            return Err(ManifestError::Files);
        }
        for (list, suffix) in [
            (&self.modules, ".rego"),
            (&self.data_files, ".json"),
            (&self.fixtures, ".json"),
        ] {
            for path in list {
                if seen.len() > MAX_FILES {
                    return Err(ManifestError::Limit);
                }
                if path.len() > 240
                    || !path.ends_with(suffix)
                    || !path.split('/').all(component)
                    || !seen.insert(path.as_str())
                {
                    return Err(ManifestError::Files);
                }
            }
        }
        if seen.iter().any(|name| {
            name.match_indices('/')
                .any(|(index, _)| name.get(..index).is_some_and(|ancestor| seen.contains(ancestor)))
        }) {
            return Err(ManifestError::Files);
        }
        Ok(())
    }
}

fn component(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default();
    let device = matches!(base, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|prefix| {
            base.strip_prefix(prefix)
                .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
        });
    !device
        && !base.is_empty()
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}
