//! What a chat keeps across a restart of the server, in the shared objects of the
//! run store ([`CoordinationStore`]), so that no second kind of storage exists:
//!
//! - the form an approver is filling in: the values given so far and the next
//!   field, under the approver's key. Nothing of it reaches the run until the
//!   form is complete.
//! - which question message belongs to which request, so that a reply to that
//!   message (WhatsApp "reply", a Slack thread) answers that request.
//!
//! Keys are hashes (the approver's id and a message id are text a channel sends),
//! values are small JSON documents. A stored form holds what the approver typed:
//! it is never written to a log, and it is deleted when the form is sent, cancelled,
//! or when the request is over or past its time limit.

use std::sync::Arc;

use graphrt_core::coordination::CoordinationStore;
use graphrt_core::store::StoreError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use sha2::Digest as _;

/// Writes of one key retried when another writer got there first.
const ATTEMPTS: usize = 3;

/// A form left halfway.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredForm {
    /// The request it fills in ([`super::reply::approval_token`]).
    pub token: String,
    pub run_id: String,
    pub values: Map<String, Json>,
    /// The field asked next.
    pub index: usize,
    /// When the request's time limit passes. The form ends with it.
    pub until_ms: Option<u64>,
}

impl StoredForm {
    /// Whether the time of the request has passed.
    pub fn timed_out(&self, now_ms: u64) -> bool {
        passed(self.until_ms, now_ms)
    }
}

/// The request a question message belongs to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredReply {
    token: String,
    /// When the note is forgotten. Later than the request's own time: see [`Keep::sweep_questions`].
    until_ms: Option<u64>,
}

/// The shared objects of a channel's server, read and written for one channel.
#[derive(Clone, Debug)]
pub struct Keep {
    store: Arc<dyn CoordinationStore>,
}

fn digest(parts: &[&str]) -> String {
    let mut hash = sha2::Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    graphrt_channel::sign::to_hex(hash.finalize().get(..16).unwrap_or_default())
}

fn form_prefix(channel: &str) -> String {
    format!("ch/{}/form/", digest(&[channel]))
}

fn reply_prefix(channel: &str) -> String {
    format!("ch/{}/reply/", digest(&[channel]))
}

fn passed(until_ms: Option<u64>, now_ms: u64) -> bool {
    until_ms.is_some_and(|until| now_ms >= until)
}

impl Keep {
    pub fn new(store: Arc<dyn CoordinationStore>) -> Self {
        Self { store }
    }

    async fn put(&self, key: &str, value: Vec<u8>) -> Result<(), StoreError> {
        for _ in 0..ATTEMPTS {
            let written = match self.store.get_object(key).await? {
                Some(current) => self.store.compare_and_swap(key, current.version, value.clone()).await,
                None => self.store.create_if_absent(key, value.clone()).await,
            };
            match written {
                Ok(_) => return Ok(()),
                Err(StoreError::Precondition(_) | StoreError::Conflict(_) | StoreError::NotFound(_)) => {}
                Err(other) => return Err(other),
            }
        }
        Err(StoreError::Conflict("the object kept changing".to_owned()))
    }

    async fn remove(&self, key: &str) -> Result<(), StoreError> {
        for _ in 0..ATTEMPTS {
            let Some(current) = self.store.get_object(key).await? else { return Ok(()) };
            match self.store.delete_object(key, current.version).await {
                Ok(_) => return Ok(()),
                Err(StoreError::Precondition(_)) => {}
                Err(other) => return Err(other),
            }
        }
        Err(StoreError::Conflict("the object kept changing".to_owned()))
    }

    /// Keep the form `approver` is filling in, replacing the one kept before.
    ///
    /// @throws StoreError - The store refused. The message never holds a value of the form.
    pub async fn save_form(&self, channel: &str, approver: &str, form: &StoredForm) -> Result<(), StoreError> {
        let key = format!("{}{}", form_prefix(channel), digest(&[approver]));
        let value = serde_json::to_vec(form).map_err(|error| StoreError::Corrupt(error.to_string()))?;
        self.put(&key, value).await
    }

    /// The form `approver` left halfway, if one is kept. One that cannot be read is deleted.
    ///
    /// @throws StoreError - The store refused.
    pub async fn load_form(&self, channel: &str, approver: &str) -> Result<Option<StoredForm>, StoreError> {
        let key = format!("{}{}", form_prefix(channel), digest(&[approver]));
        let Some(found) = self.store.get_object(&key).await? else { return Ok(None) };
        match serde_json::from_slice::<StoredForm>(&found.value) {
            Ok(form) => Ok(Some(form)),
            Err(_) => {
                self.remove(&key).await?;
                Ok(None)
            }
        }
    }

    /// Forget the form of `approver`.
    ///
    /// @throws StoreError - The store refused.
    pub async fn drop_form(&self, channel: &str, approver: &str) -> Result<(), StoreError> {
        self.remove(&format!("{}{}", form_prefix(channel), digest(&[approver]))).await
    }

    /// Forget every kept form of `run_id`, or only those of the request `token` when one is given.
    ///
    /// @throws StoreError - The store refused.
    pub async fn drop_forms_of(&self, channel: &str, run_id: &str, token: Option<&str>) -> Result<(), StoreError> {
        for (key, found) in self.store.list_objects(&form_prefix(channel)).await? {
            let matches = serde_json::from_slice::<StoredForm>(&found.value)
                .map(|form| form.run_id == run_id && token.is_none_or(|token| form.token == token))
                // A record that cannot be read belongs to no request.
                .unwrap_or(true);
            if matches {
                self.remove(&key).await?;
            }
        }
        Ok(())
    }

    /// Note, until `until_ms`, that the messages `ids`, sent to `approver`, ask the request `token`.
    ///
    /// @throws StoreError - The store refused.
    pub async fn note_question(
        &self,
        channel: &str,
        approver: &str,
        ids: &[String],
        token: &str,
        until_ms: u64,
    ) -> Result<(), StoreError> {
        let value = serde_json::to_vec(&StoredReply { token: token.to_owned(), until_ms: Some(until_ms) })
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        for id in ids {
            let key = format!("{}{}", reply_prefix(channel), digest(&[approver, id]));
            self.put(&key, value.clone()).await?;
        }
        Ok(())
    }

    /// The token of the request the message `id` (sent to `approver`) asks, if it
    /// is one of the question messages and its note has not run out.
    ///
    /// @throws StoreError - The store refused.
    pub async fn question_token(
        &self,
        channel: &str,
        approver: &str,
        id: &str,
        now_ms: u64,
    ) -> Result<Option<String>, StoreError> {
        let key = format!("{}{}", reply_prefix(channel), digest(&[approver, id]));
        let Some(found) = self.store.get_object(&key).await? else { return Ok(None) };
        match serde_json::from_slice::<StoredReply>(&found.value) {
            Ok(reply) if !passed(reply.until_ms, now_ms) => Ok(Some(reply.token)),
            _ => {
                self.remove(&key).await?;
                Ok(None)
            }
        }
    }

    /// Delete the half-filled forms whose time has passed.
    ///
    /// @returns How many were deleted.
    /// @throws StoreError - The store refused.
    pub async fn sweep_forms(&self, channel: &str, now_ms: u64) -> Result<usize, StoreError> {
        let mut deleted = 0;
        for (key, found) in self.store.list_objects(&form_prefix(channel)).await? {
            let stale =
                serde_json::from_slice::<StoredForm>(&found.value).map(|form| form.timed_out(now_ms)).unwrap_or(true);
            if stale {
                self.remove(&key).await?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// Delete the notes whose time has passed. A note outlives its request on purpose: a reply to the
    /// question of a request that is answered must find that out, not be taken for an ordinary message.
    ///
    /// @returns How many were deleted.
    /// @throws StoreError - The store refused.
    pub async fn sweep_questions(&self, channel: &str, now_ms: u64) -> Result<usize, StoreError> {
        let mut deleted = 0;
        for (key, found) in self.store.list_objects(&reply_prefix(channel)).await? {
            let stale = serde_json::from_slice::<StoredReply>(&found.value)
                .map(|reply| passed(reply.until_ms, now_ms))
                .unwrap_or(true);
            if stale {
                self.remove(&key).await?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::store::MemoryStore;

    fn keep() -> Keep {
        Keep::new(Arc::new(MemoryStore::new()))
    }

    fn form(token: &str, run: &str, until_ms: Option<u64>) -> StoredForm {
        let Json::Object(values) = json!({ "amount": 75 }) else { panic!("an object") };
        StoredForm { token: token.to_owned(), run_id: run.to_owned(), values, index: 1, until_ms }
    }

    #[tokio::test]
    async fn a_form_is_kept_per_approver_replaced_and_dropped() {
        let keep = keep();
        keep.save_form("ops", "6281", &form("aa", "r1", None)).await.unwrap();
        let mut later = form("aa", "r1", None);
        later.index = 2;
        keep.save_form("ops", "6281", &later).await.unwrap();
        assert_eq!(keep.load_form("ops", "6281").await.unwrap(), Some(later));
        assert_eq!(keep.load_form("ops", "6282").await.unwrap(), None, "another approver");
        assert_eq!(keep.load_form("other", "6281").await.unwrap(), None, "another channel");
        keep.drop_form("ops", "6281").await.unwrap();
        assert_eq!(keep.load_form("ops", "6281").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_form_knows_when_the_time_of_its_request_has_passed() {
        let kept = form("aa", "r1", Some(1_000));
        assert!(!kept.timed_out(999));
        assert!(kept.timed_out(1_000));
        assert!(!form("aa", "r1", None).timed_out(u64::MAX), "no limit: it ends with the request");
    }

    #[tokio::test]
    async fn the_sweep_deletes_forms_past_their_time_only() {
        let keep = keep();
        keep.save_form("ops", "a", &form("t1", "r1", Some(1_000))).await.unwrap();
        keep.save_form("ops", "b", &form("t2", "r2", Some(9_000))).await.unwrap();
        assert_eq!(keep.sweep_forms("ops", 5_000).await.unwrap(), 1);
        assert!(keep.load_form("ops", "a").await.unwrap().is_none());
        assert!(keep.load_form("ops", "b").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn forms_of_a_run_or_a_request_are_dropped_and_others_stay() {
        let keep = keep();
        keep.save_form("ops", "a", &form("t1", "r1", None)).await.unwrap();
        keep.save_form("ops", "b", &form("t2", "r1", None)).await.unwrap();
        keep.save_form("ops", "c", &form("t3", "r2", None)).await.unwrap();
        keep.drop_forms_of("ops", "r1", Some("t1")).await.unwrap();
        assert!(keep.load_form("ops", "a").await.unwrap().is_none());
        assert!(keep.load_form("ops", "b").await.unwrap().is_some(), "another request of the run");
        keep.drop_forms_of("ops", "r1", None).await.unwrap();
        assert!(keep.load_form("ops", "b").await.unwrap().is_none());
        assert!(keep.load_form("ops", "c").await.unwrap().is_some(), "another run");
    }

    #[tokio::test]
    async fn a_question_message_names_its_request_for_its_approver_only_until_the_note_runs_out() {
        let keep = keep();
        let ids = vec!["wamid.1".to_owned(), "wamid.2".to_owned()];
        keep.note_question("ops", "6281", &ids, "tok", 5_000).await.unwrap();
        for id in ["wamid.1", "wamid.2"] {
            assert_eq!(keep.question_token("ops", "6281", id, 1).await.unwrap().as_deref(), Some("tok"));
        }
        assert_eq!(keep.question_token("ops", "6282", "wamid.1", 1).await.unwrap(), None, "not their message");
        assert_eq!(keep.question_token("ops", "6281", "wamid.9", 1).await.unwrap(), None);
        assert_eq!(keep.question_token("ops", "6281", "wamid.1", 5_000).await.unwrap(), None, "run out");
        // `wamid.2` was not looked up: only the sweep takes it.
        assert_eq!(keep.sweep_questions("ops", 4_999).await.unwrap(), 0);
        assert_eq!(keep.sweep_questions("ops", 5_000).await.unwrap(), 1);
        assert_eq!(keep.question_token("ops", "6281", "wamid.2", 1).await.unwrap(), None);
    }
}
