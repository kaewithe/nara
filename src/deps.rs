//! Dependency specifications shared by the AUR resolver.
//!
//! Arch dependency strings look like `name`, `name>=1.2`, `name=1.2-3`,
//! `name<2`. Version comparison delegates to libalpm so behaviour matches
//! pacman exactly.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use anyhow::{bail, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ge,
    Le,
    Gt,
    Lt,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ge => ">=",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Lt => "<",
        }
    }
}

/// A single dependency requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepSpec {
    pub name: String,
    pub op: Option<Op>,
    pub version: Option<String>,
}

impl DepSpec {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            op: None,
            version: None,
        }
    }

    /// Does `version` satisfy this requirement?
    pub fn matches_version(&self, version: &str) -> bool {
        let (Some(op), Some(required)) = (self.op, self.version.as_deref()) else {
            return true;
        };
        let ordering = compare(version, required);
        match op {
            Op::Eq => ordering == Ordering::Equal,
            Op::Ge => ordering != Ordering::Less,
            Op::Le => ordering != Ordering::Greater,
            Op::Gt => ordering == Ordering::Greater,
            Op::Lt => ordering == Ordering::Less,
        }
    }

    /// Does a package with `name`/`version`/`provides` satisfy this spec?
    pub fn satisfied_by(&self, name: &str, version: &str, provides: &[String]) -> bool {
        if self.name == name {
            return self.matches_version(version);
        }
        for provide in provides {
            let Ok(spec) = DepSpec::from_str(provide) else {
                continue;
            };
            if spec.name != self.name {
                continue;
            }
            if self.op.is_none() {
                return true;
            }
            // An unversioned provide inherits the package version, matching
            // pacman's behaviour for versioned dependencies.
            let provided_version = spec.version.as_deref().unwrap_or(version);
            if self.matches_version(provided_version) {
                return true;
            }
        }
        false
    }
}

impl FromStr for DepSpec {
    type Err = anyhow::Error;

    fn from_str(input: &str) -> Result<Self> {
        let input = input.trim();
        if input.is_empty() {
            bail!("empty dependency");
        }

        let mut op = None;
        let mut split = input.len();
        for (index, byte) in input.bytes().enumerate() {
            let candidate = match byte {
                b'=' => Some(Op::Eq),
                b'>' => Some(Op::Gt),
                b'<' => Some(Op::Lt),
                _ => None,
            };
            if let Some(mut candidate) = candidate {
                // Distinguish >= and <= from > and <.
                if (byte == b'>' || byte == b'<') && input.as_bytes().get(index + 1) == Some(&b'=')
                {
                    candidate = if byte == b'>' { Op::Ge } else { Op::Le };
                }
                op = Some(candidate);
                split = index;
                break;
            }
        }

        let name = input[..split].trim();
        if name.is_empty() {
            bail!("dependency {input:?} has no package name");
        }

        let (version, op) = match op {
            None => (None, None),
            Some(op) => {
                let offset = match op {
                    Op::Ge | Op::Le => 2,
                    _ => 1,
                };
                let rest = input[split + offset..].trim();
                if rest.is_empty() {
                    bail!("dependency {input:?} has an operator but no version");
                }
                (Some(rest.to_owned()), Some(op))
            }
        };

        Ok(Self {
            name: name.to_owned(),
            op,
            version,
        })
    }
}

impl fmt::Display for DepSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.op, self.version.as_deref()) {
            (Some(op), Some(version)) => write!(f, "{}{}{}", self.name, op.as_str(), version),
            _ => f.write_str(&self.name),
        }
    }
}

/// Compare two Arch package versions using libalpm.
pub fn compare(a: &str, b: &str) -> Ordering {
    alpm::vercmp(a.to_owned(), b.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_name() {
        let spec: DepSpec = "glibc".parse().unwrap();
        assert_eq!(spec.name, "glibc");
        assert!(spec.op.is_none());
        assert!(spec.matches_version("2.39"));
    }

    #[test]
    fn parses_versioned() {
        let spec: DepSpec = "python>=3.12".parse().unwrap();
        assert_eq!(spec.name, "python");
        assert_eq!(spec.op, Some(Op::Ge));
        assert_eq!(spec.version.as_deref(), Some("3.12"));
        assert!(spec.matches_version("3.13"));
        assert!(spec.matches_version("3.12"));
        assert!(!spec.matches_version("3.11"));
    }

    #[test]
    fn parses_equality() {
        let spec: DepSpec = "foo=1.0-1".parse().unwrap();
        assert_eq!(spec.op, Some(Op::Eq));
        assert!(spec.matches_version("1.0-1"));
        assert!(!spec.matches_version("1.0-2"));
    }

    #[test]
    fn rejects_incomplete_operator() {
        assert!("foo>=".parse::<DepSpec>().is_err());
        assert!("".parse::<DepSpec>().is_err());
    }

    #[test]
    fn provides_version() {
        let spec: DepSpec = "libfoo>=2".parse().unwrap();
        assert!(spec.satisfied_by("bar", "9", &["libfoo=3".to_owned()]));
        assert!(!spec.satisfied_by("bar", "9", &["libfoo=1".to_owned()]));
        // Unversioned provide inherits the package version.
        assert!(spec.satisfied_by("bar", "2.5", &["libfoo".to_owned()]));
    }

    #[test]
    fn name_match_is_authoritative() {
        let spec: DepSpec = "foo>=2".parse().unwrap();
        assert!(spec.satisfied_by("foo", "2.1", &[]));
        assert!(!spec.satisfied_by("foo", "1.9", &[]));
    }

    #[test]
    fn arch_version_ordering() {
        assert_eq!(compare("1:1.0-1", "1.0-1"), Ordering::Greater);
        assert_eq!(compare("1.0-2", "1.0-1"), Ordering::Greater);
        assert_eq!(compare("1.0", "1.0"), Ordering::Equal);
    }
}
