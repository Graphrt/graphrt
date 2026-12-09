//! References to secrets kept in AWS Secrets Manager, the format of
//! `--secret NAME=arn:aws:secretsmanager:...` and of `GRAPHRT_SECRET_REFS`.
//!
//! The deployer stores only the reference (a name and an ARN, with an optional
//! JSON field), so the value never sits in the function's environment. The
//! server reads the value when it starts.

use std::fmt;

/// Environment variable holding the references (`NAME=arn[#field]`, comma separated).
pub const SECRET_REFS_ENV: &str = "GRAPHRT_SECRET_REFS";
const ARN_PREFIX: &str = "arn:aws";

/// One secret in Secrets Manager, taken as the variable `name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRef {
    /// Environment variable the agent reads.
    pub name: String,
    /// ARN of the Secrets Manager secret.
    pub arn: String,
    /// Key of the JSON object in the secret to take, else the whole string.
    pub field: Option<String>,
}

impl SecretRef {
    /// Reads `NAME=arn:aws:secretsmanager:<region>:<account>:secret:<id>[#field]`.
    ///
    /// @throws String - what is wrong with the argument
    pub fn parse(argument: &str) -> Result<Self, String> {
        let (name, rest) = argument.split_once('=').ok_or("expected NAME=arn:aws:secretsmanager:...")?;
        if !is_env_name(name) {
            return Err(format!("{name:?} is not a valid environment variable name"));
        }
        let (arn, field) = match rest.split_once('#') {
            Some((arn, field)) => (arn, Some(field)),
            None => (rest, None),
        };
        let parts: Vec<&str> = arn.split(':').collect();
        let is_secret = match parts.as_slice() {
            ["arn", partition, "secretsmanager", region, account, "secret", id, ..] => {
                partition.starts_with("aws")
                    && !region.is_empty()
                    && account.len() == 12
                    && account.bytes().all(|b| b.is_ascii_digit())
                    && !id.is_empty()
            }
            _ => false,
        };
        if !is_secret || arn.bytes().any(|b| b.is_ascii_whitespace() || b == b',') {
            return Err(
                "expected an ARN like arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:name-AbCdEf".to_owned()
            );
        }
        if let Some(field) = field
            && (field.is_empty()
                || !field.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')))
        {
            return Err(format!("the field after # ({field:?}) may have letters, digits, `_`, `-` and `.` only"));
        }
        Ok(Self { name: name.to_owned(), arn: arn.to_owned(), field: field.map(str::to_owned) })
    }

    /// The region the secret lives in.
    #[must_use]
    pub fn region(&self) -> &str {
        self.arn.split(':').nth(3).unwrap_or_default()
    }

    fn encode(&self) -> String {
        match &self.field {
            Some(field) => format!("{}={}#{field}", self.name, self.arn),
            None => format!("{}={}", self.name, self.arn),
        }
    }
}

impl fmt::Display for SecretRef {
    /// The secret as the logs name it: no value, only where it is read from.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{} ({} field {field})", self.name, self.arn),
            None => write!(f, "{} ({})", self.name, self.arn),
        }
    }
}

/// Whether a `--secret` argument is a reference (`NAME=arn:aws...`) rather than a plain `NAME`.
#[must_use]
pub fn is_reference(argument: &str) -> bool {
    argument.split_once('=').is_some_and(|(_, rest)| rest.starts_with(ARN_PREFIX))
}

/// The stored form of `refs`.
#[must_use]
pub fn encode(refs: &[SecretRef]) -> String {
    refs.iter().map(SecretRef::encode).collect::<Vec<_>>().join(",")
}

/// Reads the stored form; an empty text gives no reference.
///
/// @throws String - the entry that does not parse
pub fn decode(value: &str) -> Result<Vec<SecretRef>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| SecretRef::parse(entry).map_err(|error| format!("{SECRET_REFS_ENV}: {error}")))
        .collect()
}

fn is_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ARN: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:prod/openai-AbCdEf";

    #[test]
    fn a_reference_parses_with_and_without_a_field() {
        let plain = SecretRef::parse(&format!("OPENAI_API_KEY={ARN}")).unwrap();
        assert_eq!(plain.name, "OPENAI_API_KEY");
        assert_eq!(plain.arn, ARN);
        assert_eq!(plain.field, None);
        assert_eq!(plain.region(), "ap-southeast-1");
        let field = SecretRef::parse(&format!("KEY={ARN}#api_key")).unwrap();
        assert_eq!(field.field.as_deref(), Some("api_key"));
        let both = [plain, field];
        assert_eq!(decode(&encode(&both)).unwrap(), both);
        assert!(decode("").unwrap().is_empty());
    }

    #[test]
    fn bad_references_say_what_is_wrong() {
        for bad in [
            "KEY",
            "1KEY=arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:x",
            "KEY=arn:aws:s3:::bucket",
            "KEY=arn:aws:secretsmanager:ap-southeast-1:12345:secret:x",
            "KEY=arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:x#",
            "KEY=arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:x#a b",
        ] {
            assert!(SecretRef::parse(bad).is_err(), "{bad}");
        }
        assert!(is_reference(&format!("A={ARN}")));
        assert!(!is_reference("A"));
        assert!(!is_reference("A=value"));
    }

    #[test]
    fn display_never_has_a_value() {
        let reference = SecretRef::parse(&format!("KEY={ARN}#f")).unwrap();
        assert!(reference.to_string().contains("secret:prod/openai"));
    }
}
