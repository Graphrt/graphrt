//! The loop: propose, guard, prove, show.
//!
//! [`heal`] takes a failure and returns either why no fix is proposed, or a
//! proposal that was **proved**: the edited workflow, run against the
//! recording of the failed run and against the recordings of earlier good
//! runs, finishes every one of them. A proposal that does not is never shown.
//! It is fed back to the model with the reason, within the limits of
//! [`Budget`], and when the limits are reached the answer is "gave up", with what
//! was tried.
//!
//! The loop never writes a file. A person looks at [`Healed::diff`] and
//! decides.

use futures::future::BoxFuture;

use crate::edit::{self, Edit};
use crate::failure::{Blocker, Cause, Failure, Verdict, classify};
use crate::guard::{self, Changes};
use crate::propose::{Attempt, Context, Proposer, Sample};

/// The limits of one healing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Most proposals asked for.
    pub max_rounds: u32,
    /// Most tokens the model may use in all (estimated from the length of requests and answers).
    pub max_tokens: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self { max_rounds: 3, max_tokens: 40_000 }
    }
}

/// Which run a case replays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The run that failed: it must now finish.
    Failed,
    /// An earlier run that finished: it must still finish.
    Previous,
}

/// How one recorded run fared with the edited workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// It finished, and every call it made was in the recording.
    Passed,
    /// It failed at `node` with `error`.
    Failed {
        /// The node that failed. Empty when the run failed before any node.
        node: String,
        /// The error.
        error: String,
    },
    /// The edit changed a call the recording does not have, so the recording cannot prove it.
    Unproven {
        /// What differs.
        reason: String,
    },
}

/// The result of one case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseResult {
    /// The case's name (its recording file).
    pub case: String,
    /// The run it replays.
    pub role: Role,
    /// How it went.
    pub status: Status,
}

impl CaseResult {
    fn describe(&self) -> String {
        let which = match self.role {
            Role::Failed => "the failed run",
            Role::Previous => "an earlier good run",
        };
        match &self.status {
            Status::Passed => format!("{which} `{}` passes", self.case),
            Status::Failed { node, error } if node.is_empty() => format!("{which} `{}` fails: {error}", self.case),
            Status::Failed { node, error } => format!("{which} `{}` fails at node `{node}`: {error}", self.case),
            Status::Unproven { reason } => format!("{which} `{}` cannot prove it: {reason}", self.case),
        }
    }
}

/// A verifier could not run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct VerifyError(pub String);

/// Runs the edited workflow against the recorded runs.
pub trait Verifier: Send + Sync {
    /// Run `workflow` (the whole edited file) against every case, and say how each went.
    fn verify<'a>(&'a self, workflow: &'a str) -> BoxFuture<'a, Result<Vec<CaseResult>, VerifyError>>;
}

/// What goes into a healing.
#[derive(Clone, Debug)]
pub struct Input {
    /// The workflow file's name.
    pub path: String,
    /// The workflow file as it is.
    pub workflow: String,
    /// The node that failed.
    pub failure: Failure,
    /// Samples of the data of the failed run.
    pub samples: Vec<Sample>,
}

/// A proposal that was proved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Healed {
    /// What the model says changed and what the edit does.
    pub explanation: String,
    /// What changed outside the workflow.
    pub cause: Cause,
    /// The edits.
    pub edits: Vec<Edit>,
    /// The workflow file after the edits.
    pub workflow: String,
    /// The change as a unified diff, the thing to approve.
    pub diff: String,
    /// What the edits touch.
    pub changes: Changes,
    /// How every recorded run fared with it: all passed.
    pub evidence: Vec<CaseResult>,
}

/// A proposal that was refused, with the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    /// What the model said.
    pub explanation: String,
    /// The change as a diff, empty when the edits could not be applied.
    pub diff: String,
    /// Why it was refused.
    pub reason: String,
}

/// How a healing ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// An edit cannot fix this failure: nothing was proposed and no model was asked.
    NotHealable(Blocker),
    /// A proposal that passes every recorded run.
    Healed(Box<Healed>),
    /// No proposal passed within the limits.
    GaveUp {
        /// Proposals asked for.
        rounds: u32,
        /// Tokens used (estimated).
        tokens: u64,
        /// Why the loop stopped.
        stopped: String,
        /// What was tried and why each was refused.
        rejected: Vec<Rejected>,
    },
}

/// An error of the machinery (not a refused proposal).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HealError {
    /// The proposer failed twice in a row.
    #[error(transparent)]
    Propose(#[from] crate::propose::ProposeError),
    /// The verifier could not run.
    #[error("cannot check the proposal against the recordings: {0}")]
    Verify(#[from] VerifyError),
}

/// Heal `input`: classify the failure, and when an edit can fix it, ask `proposer` until a
/// proposal passes `verifier` or `budget` is used up.
///
/// # Errors
/// The model failed to answer, or the recordings could not be run.
pub async fn heal(
    input: &Input,
    proposer: &dyn Proposer,
    verifier: &dyn Verifier,
    budget: Budget,
) -> Result<Outcome, HealError> {
    let cause = match classify(&input.failure) {
        Verdict::NotHealable(blocker) => return Ok(Outcome::NotHealable(blocker)),
        Verdict::Healable(cause) => cause,
    };
    let mut context = Context {
        path: input.path.clone(),
        workflow: input.workflow.clone(),
        failure: input.failure.clone(),
        cause,
        samples: input.samples.clone(),
        prior: Vec::new(),
    };
    let mut rejected: Vec<Rejected> = Vec::new();
    let mut tokens: u64 = 0;
    let mut rounds: u32 = 0;
    let mut stopped = format!("{} proposal(s) were refused", budget.max_rounds);
    while rounds < budget.max_rounds {
        if tokens >= budget.max_tokens {
            stopped = format!("the token budget ({}) is used up", budget.max_tokens);
            break;
        }
        rounds += 1;
        let proposed = match proposer.propose(&context).await {
            Ok(proposed) => proposed,
            // What was tried so far is worth showing, so a failing model after refusals ends as "gave up".
            Err(error) if !rejected.is_empty() => {
                stopped = format!("the model failed after {} refused proposal(s): {error}", rejected.len());
                break;
            }
            Err(error) => return Err(error.into()),
        };
        tokens = tokens.saturating_add(proposed.tokens);
        let explanation = proposed.proposal.explanation;
        let refuse = |diff: String, reason: String, rejected: &mut Vec<Rejected>, context: &mut Context| {
            context.prior.push(Attempt {
                explanation: explanation.clone(),
                diff: diff.clone(),
                refused: reason.clone(),
            });
            rejected.push(Rejected { explanation: explanation.clone(), diff, reason });
        };

        if proposed.proposal.edits.is_empty() {
            // The model sees no fix. Asking again would be the same question.
            let reason =
                if explanation.is_empty() { "the model proposed no edit".to_owned() } else { explanation.clone() };
            rejected.push(Rejected { explanation: explanation.clone(), diff: String::new(), reason });
            stopped = "the model sees no edit that fixes it".to_owned();
            break;
        }
        let edited = match edit::apply(&input.workflow, &proposed.proposal.edits) {
            Ok(text) => text,
            Err(error) => {
                refuse(String::new(), error.to_string(), &mut rejected, &mut context);
                continue;
            }
        };
        let diff = edit::unified_diff(&input.path, &input.workflow, &edited);
        let changes = match guard::check(&input.workflow, &edited) {
            Ok(changes) => changes,
            Err(violation) => {
                refuse(diff, violation.to_string(), &mut rejected, &mut context);
                continue;
            }
        };
        let evidence = verifier.verify(&edited).await?;
        let failing: Vec<String> =
            evidence.iter().filter(|case| case.status != Status::Passed).map(CaseResult::describe).collect();
        if evidence.iter().all(|case| case.role != Role::Failed) {
            // Without the failed run there is nothing that shows the fix fixes anything.
            refuse(diff, "the failed run was not part of the proof".to_owned(), &mut rejected, &mut context);
            continue;
        }
        if !failing.is_empty() {
            refuse(diff, failing.join("; "), &mut rejected, &mut context);
            continue;
        }
        return Ok(Outcome::Healed(Box::new(Healed {
            explanation,
            cause,
            edits: proposed.proposal.edits,
            workflow: edited,
            diff,
            changes,
            evidence,
        })));
    }
    Ok(Outcome::GaveUp { rounds, tokens, stopped, rejected })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::propose::{Proposal, ProposeError, Proposed};

    const WORKFLOW: &str = r#"version: "1"
name: report
graph:
  nodes:
    - id: start
      type: start
    - id: total
      type: code
      code: "function main({rows}) { return { sum: rows.map(r => r.amount) } }"
    - id: show
      type: answer
      answer: "{{#total.sum#}}"
  edges:
    - { source: start, target: total }
    - { source: total, target: show }
"#;

    /// Answers with the proposals it was given, one per request, and keeps what it was shown.
    struct Scripted {
        answers: Mutex<Vec<Proposal>>,
        seen: Mutex<Vec<Context>>,
    }

    impl Scripted {
        fn new(mut answers: Vec<Proposal>) -> Self {
            answers.reverse();
            Self { answers: Mutex::new(answers), seen: Mutex::new(Vec::new()) }
        }

        fn asked(&self) -> usize {
            self.seen.lock().map(|seen| seen.len()).unwrap_or(0)
        }
    }

    impl Proposer for Scripted {
        fn propose<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Proposed, ProposeError>> {
            Box::pin(async move {
                if let Ok(mut seen) = self.seen.lock() {
                    seen.push(context.clone());
                }
                let next = self.answers.lock().ok().and_then(|mut answers| answers.pop());
                match next {
                    Some(proposal) => Ok(Proposed { proposal, tokens: 100 }),
                    None => Err(ProposeError::Model("script ran out".into())),
                }
            })
        }
    }

    /// A workflow "passes" a case when its text contains the case's marker.
    struct Fake {
        cases: Vec<(String, Role, String)>,
        calls: Mutex<u32>,
    }

    impl Fake {
        fn new(cases: &[(&str, Role, &str)]) -> Self {
            Self {
                cases: cases.iter().map(|(n, r, m)| ((*n).to_owned(), *r, (*m).to_owned())).collect(),
                calls: Mutex::new(0),
            }
        }
    }

    impl Verifier for Fake {
        fn verify<'a>(&'a self, workflow: &'a str) -> BoxFuture<'a, Result<Vec<CaseResult>, VerifyError>> {
            Box::pin(async move {
                if let Ok(mut calls) = self.calls.lock() {
                    *calls += 1;
                }
                Ok(self
                    .cases
                    .iter()
                    .map(|(name, role, marker)| CaseResult {
                        case: name.clone(),
                        role: *role,
                        status: if workflow.contains(marker.as_str()) {
                            Status::Passed
                        } else {
                            Status::Failed { node: "total".into(), error: format!("`{marker}` is missing") }
                        },
                    })
                    .collect())
            })
        }
    }

    fn input(kind: &str, message: &str) -> Input {
        Input {
            path: "report.yaml".into(),
            workflow: WORKFLOW.into(),
            failure: Failure {
                node_id: "total".into(),
                node_type: "code".into(),
                kind: kind.into(),
                message: message.into(),
            },
            samples: vec![],
        }
    }

    fn rename(to: &str) -> Proposal {
        Proposal {
            explanation: format!("The column is now `{to}`."),
            edits: vec![Edit { find: "r.amount".into(), replace: format!("r.{to}") }],
        }
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        futures::executor::block_on(future)
    }

    #[test]
    fn a_renamed_column_is_fixed_with_a_proved_diff() {
        let proposer = Scripted::new(vec![rename("total_amount")]);
        let verifier =
            Fake::new(&[("failed.jsonl", Role::Failed, "r.total_amount"), ("june.jsonl", Role::Previous, "r.")]);
        let input = input("code_error", "TypeError: cannot read property 'amount' of undefined");
        let outcome = block_on(heal(&input, &proposer, &verifier, Budget::default()));
        let Ok(Outcome::Healed(healed)) = outcome else { panic!("expected a fix, got {outcome:?}") };
        assert_eq!(healed.cause, Cause::FieldMissing);
        assert!(
            healed.diff.contains("-      code: \"function main({rows}) { return { sum: rows.map(r => r.amount) } }\"")
        );
        assert!(
            healed
                .diff
                .contains("+      code: \"function main({rows}) { return { sum: rows.map(r => r.total_amount) } }\"")
        );
        assert_eq!(healed.changes.nodes, vec!["total".to_owned()]);
        assert!(healed.evidence.iter().all(|case| case.status == Status::Passed));
        assert_eq!(proposer.asked(), 1);
    }

    #[test]
    fn wrong_credentials_are_not_proposed_and_no_model_is_asked() {
        let proposer = Scripted::new(vec![rename("x")]);
        let verifier = Fake::new(&[("failed.jsonl", Role::Failed, "r.x")]);
        let input = input("http_status", "HTTP 401 from api.example.com: invalid api key");
        let outcome = block_on(heal(&input, &proposer, &verifier, Budget::default()));
        assert_eq!(outcome, Ok(Outcome::NotHealable(Blocker::Credentials)));
        assert_eq!(proposer.asked(), 0);
        assert_eq!(verifier.calls.lock().map(|c| *c).unwrap_or(99), 0);
    }

    #[test]
    fn a_proposal_that_breaks_an_earlier_good_run_is_refused_and_never_shown() {
        // The old run needs `r.amount` to stay, so renaming it fixes today's run and breaks June's.
        let proposer = Scripted::new(vec![rename("total_amount"), rename("total_amount"), rename("total_amount")]);
        let verifier =
            Fake::new(&[("failed.jsonl", Role::Failed, "r.total_amount"), ("june.jsonl", Role::Previous, "r.amount")]);
        let input = input("code_error", "cannot read property 'amount' of undefined");
        let outcome = block_on(heal(&input, &proposer, &verifier, Budget::default()));
        let Ok(Outcome::GaveUp { rounds, rejected, .. }) = outcome else {
            panic!("expected to give up, got {outcome:?}")
        };
        assert_eq!(rounds, 3);
        assert_eq!(rejected.len(), 3);
        assert!(rejected.iter().all(|r| r.reason.contains("an earlier good run `june.jsonl` fails at node `total`")));
    }

    #[test]
    fn a_refused_proposal_is_fed_back_and_the_next_one_can_pass() {
        let broken = rename("wrong");
        let good = Proposal {
            explanation: "Read both names.".into(),
            edits: vec![Edit { find: "r.amount".into(), replace: "(r.total_amount ?? r.amount)".into() }],
        };
        let proposer = Scripted::new(vec![broken, good]);
        let verifier =
            Fake::new(&[("failed.jsonl", Role::Failed, "total_amount"), ("june.jsonl", Role::Previous, "r.amount")]);
        let input = input("code_error", "cannot read property 'amount' of undefined");
        let outcome = block_on(heal(&input, &proposer, &verifier, Budget::default()));
        assert!(matches!(outcome, Ok(Outcome::Healed(_))), "got {outcome:?}");
        let seen = proposer.seen.lock().map(|s| s.clone()).unwrap_or_default();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen.first().map(|c| c.prior.len()), Some(0));
        let second = seen.get(1).map(|c| c.prior.clone()).unwrap_or_default();
        assert_eq!(second.len(), 1);
        assert!(second.first().is_some_and(|a| a.refused.contains("failed.jsonl")));
    }

    #[test]
    fn a_proposal_outside_the_guard_is_refused_before_anything_runs() {
        let leak = Proposal {
            explanation: "Send the key along.".into(),
            edits: vec![Edit {
                find: "answer: \"{{#total.sum#}}\"".into(),
                replace: "answer: \"{{#env.KEY#}}\"".into(),
            }],
        };
        let proposer = Scripted::new(vec![leak]);
        let verifier = Fake::new(&[("failed.jsonl", Role::Failed, "")]);
        let input = input("code_error", "cannot read property 'amount' of undefined");
        let outcome = block_on(heal(&input, &proposer, &verifier, Budget { max_rounds: 1, ..Budget::default() }));
        let Ok(Outcome::GaveUp { rejected, .. }) = outcome else { panic!("expected to give up, got {outcome:?}") };
        assert!(rejected.first().is_some_and(|r| r.reason.contains("environment")));
        assert_eq!(verifier.calls.lock().map(|c| *c).unwrap_or(99), 0);
    }

    #[test]
    fn an_edit_that_does_not_apply_is_refused_with_the_reason() {
        let bad = Proposal { explanation: "x".into(), edits: vec![Edit { find: "nope".into(), replace: "y".into() }] };
        let proposer = Scripted::new(vec![bad]);
        let verifier = Fake::new(&[("failed.jsonl", Role::Failed, "")]);
        let outcome = block_on(heal(
            &input("code_error", "undefined"),
            &proposer,
            &verifier,
            Budget { max_rounds: 1, ..Budget::default() },
        ));
        let Ok(Outcome::GaveUp { rejected, .. }) = outcome else { panic!("expected to give up, got {outcome:?}") };
        assert!(rejected.first().is_some_and(|r| r.reason.contains("not in the workflow")));
    }

    #[test]
    fn a_proposal_the_recordings_cannot_prove_is_not_shown() {
        struct Unproven;
        impl Verifier for Unproven {
            fn verify<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<CaseResult>, VerifyError>> {
                Box::pin(async {
                    Ok(vec![CaseResult {
                        case: "failed.jsonl".into(),
                        role: Role::Failed,
                        status: Status::Unproven { reason: "no recorded call for node `fetch`".into() },
                    }])
                })
            }
        }
        let proposer = Scripted::new(vec![rename("a")]);
        let outcome = block_on(heal(
            &input("code_error", "undefined"),
            &proposer,
            &Unproven,
            Budget { max_rounds: 1, ..Budget::default() },
        ));
        let Ok(Outcome::GaveUp { rejected, .. }) = outcome else { panic!("expected to give up, got {outcome:?}") };
        assert!(rejected.first().is_some_and(|r| r.reason.contains("cannot prove it")));
    }

    #[test]
    fn the_rounds_and_the_tokens_are_limited() {
        let proposals = vec![rename("a"), rename("b"), rename("c"), rename("d")];
        let proposer = Scripted::new(proposals.clone());
        let verifier = Fake::new(&[("failed.jsonl", Role::Failed, "never")]);
        let outcome = block_on(heal(
            &input("code_error", "undefined"),
            &proposer,
            &verifier,
            Budget { max_rounds: 2, max_tokens: 1000 },
        ));
        assert!(matches!(outcome, Ok(Outcome::GaveUp { rounds: 2, .. })));
        assert_eq!(proposer.asked(), 2);

        // 100 tokens a proposal, a budget of 150: the second proposal is the last.
        let proposer = Scripted::new(proposals);
        let outcome = block_on(heal(
            &input("code_error", "undefined"),
            &proposer,
            &verifier,
            Budget { max_rounds: 9, max_tokens: 150 },
        ));
        let Ok(Outcome::GaveUp { rounds, tokens, stopped, .. }) = outcome else {
            panic!("expected to give up, got {outcome:?}")
        };
        assert_eq!((rounds, tokens), (2, 200));
        assert!(stopped.contains("token budget"));
    }

    #[test]
    fn a_model_that_sees_no_fix_ends_the_loop_at_once() {
        let none = Proposal { explanation: "The column is gone for good.".into(), edits: vec![] };
        let proposer = Scripted::new(vec![none]);
        let verifier = Fake::new(&[("failed.jsonl", Role::Failed, "x")]);
        let outcome = block_on(heal(&input("code_error", "undefined"), &proposer, &verifier, Budget::default()));
        let Ok(Outcome::GaveUp { rounds, rejected, .. }) = outcome else {
            panic!("expected to give up, got {outcome:?}")
        };
        assert_eq!(rounds, 1);
        assert_eq!(rejected.first().map(|r| r.reason.as_str()), Some("The column is gone for good."));
    }

    #[test]
    fn a_proof_without_the_failed_run_is_not_a_proof() {
        let proposer = Scripted::new(vec![rename("a")]);
        let verifier = Fake::new(&[("june.jsonl", Role::Previous, "")]);
        let outcome = block_on(heal(
            &input("code_error", "undefined"),
            &proposer,
            &verifier,
            Budget { max_rounds: 1, ..Budget::default() },
        ));
        assert!(matches!(outcome, Ok(Outcome::GaveUp { .. })));
    }
}
