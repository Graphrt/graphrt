//! `pii_guard` of the nodes that call a model (`llm`, `agent`, `question-classifier`,
//! `parameter-extractor`): what the model is sent is checked for personal data, locally (see
//! [`graphrt_core::pii`]), so a workflow cannot forget to put a guard node in front.
//!
//! ```yaml
//! pii_guard: block     # or `warn`; `off` (the default) checks nothing
//! ```
//!
//! The document may set the same key at its top level as the default of those nodes. The
//! text checked is the request as it would be sent: the prompt after its templates, the
//! history and the retrieved context. `block` fails the node with the kind `pii_detected`
//! before the call, so nothing leaves; `warn` runs it and lists what was found in the warnings.
//! An `agent` is checked before every turn, so the result of a tool is checked before the model
//! reads it: `block` stops the loop there.
//! Both say the type, the count and the place (`message 2 (user)`), never a value. Masked
//! tokens such as `[EMAIL_1]` (the `pii-mask` plugin) are not personal data.

use graphrt_core::node::NodeError;
use serde::Deserialize;

use crate::types::{ContentPart, Message, Role};

/// What the node does when the model input holds personal data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PiiGuard {
    #[default]
    Off,
    Warn,
    Block,
}

/// What a check found: a line for the warnings of a node that went on.
pub type Finding = String;

impl PiiGuard {
    /// Checks `messages`. `Err` stops the node (`block`), `Ok(Some(..))` is a warning.
    pub(super) fn check(self, messages: &[Message]) -> Result<Option<Finding>, NodeError> {
        if self == Self::Off {
            return Ok(None);
        }
        let mut places: Vec<(String, &str)> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            let role = match message.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            let place = format!("message {} ({role})", index + 1);
            for part in &message.content {
                if let ContentPart::Text { text } = part {
                    places.push((place.clone(), text.as_str()));
                }
            }
        }
        self.check_texts(places.iter().map(|(place, text)| (place.as_str(), *text)))
    }

    /// [`Self::check`], for a request that is not a list of messages: each text with the name
    /// of its place.
    pub(super) fn check_texts<'a>(
        self,
        texts: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Option<Finding>, NodeError> {
        if self == Self::Off {
            return Ok(None);
        }
        let mut report = graphrt_core::pii::Report::new();
        for (place, text) in texts {
            report.check(place, text);
        }
        if report.is_empty() {
            return Ok(None);
        }
        let text = format!("the model input holds {report}");
        match self {
            Self::Block => Err(NodeError::fatal(graphrt_core::pii::DETECTED, text)),
            _ => Ok(Some(text)),
        }
    }
}

/// The findings of `warn` as the `warnings` of a node's metadata.
pub(super) fn warnings(findings: &[Finding]) -> graphrt_core::value::Value {
    graphrt_core::value::Value::from(
        findings
            .iter()
            .map(|finding| graphrt_core::value::Value::from(format!("pii_guard: {finding}")))
            .collect::<Vec<_>>(),
    )
}
