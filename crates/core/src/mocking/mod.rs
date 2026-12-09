//! Shared execution contracts for data generation and code emission.
pub mod code;
pub mod data;
pub mod functions;

pub use bts_lang::{BinOp, Diag, DiagPhase, Diags, Number, SrcRange, UnaryOp, syntax};
pub use code::contracts::{Guarded, JudgeOption, Scorer, ScorerArg, ScorerKind, ScorerLang, ScorerStep};
pub use data::contracts::{Added, Agent, Case, CaseSource, Model, System, Systems, Walked, WalkedAgent};
pub use functions::{Check, Consumer, Evaluate, EvaluateError, Evaluation, Function, Helper, Known, Runtime, Whole};
