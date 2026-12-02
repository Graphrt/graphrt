//! The user a run reads and writes `scope: user` datasets for.

use graphrt_core::Selector;
use graphrt_core::memory::{USER_SOURCE_VAR, UserSource};
use graphrt_core::node::{NodeContext, NodeError};

/// The scoped id of the run's user, `<source>/<sys.user_id>` (`user/<sub>` for
/// a verified token, `api/<id>` for an id the API key holder named, see
/// [`UserSource`]), or `None` when `sys.user_id` is empty. The same id from two
/// sources is two users, as in memory.
///
/// @throws NodeError - `invalid_input` (fatal) for a `sys.user_source` that
///   names no source: a host that sets it wrongly must not fall back to a
///   shared scope.
pub(crate) fn run_user(ctx: &NodeContext) -> Result<Option<String>, NodeError> {
    let Some(id) = sys_text(ctx, "user_id") else { return Ok(None) };
    let source = match sys_text(ctx, USER_SOURCE_VAR) {
        None => UserSource::Api,
        Some(word) => UserSource::parse(word.trim()).ok_or_else(|| {
            NodeError::invalid_input("`sys.user_source` must be `user`, `api` or `channel`".to_owned())
        })?,
    };
    Ok(Some(source.scoped(&id)))
}

fn sys_text(ctx: &NodeContext, name: &str) -> Option<String> {
    let value = ctx.get(&Selector::of("sys", name))?;
    Some(value.to_text()).filter(|text| !text.trim().is_empty())
}
