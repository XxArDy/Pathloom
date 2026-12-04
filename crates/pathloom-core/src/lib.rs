//! Pathloom core: project files, boards, stages, dependency graph and computed statuses.
//! See `README.md` for the file-format notes.

mod agenda;
mod agents;
mod apply;
mod approvals;
mod board;
mod check;
mod claims;
mod error;
mod evidence;
mod export;
mod quickadd;
mod schedule;
mod import;
pub mod events;
pub mod commits;
mod fsutil;
pub mod gitsrc;
mod hash;
mod history;
mod interchange;
mod indexkey;
mod keygen;
mod layout;
pub mod link;
mod log;
mod model;
mod next;
mod project;
mod proposals;
mod rename;
mod protocol;
mod report;
mod review;
mod shots;
mod session;
mod stagefile;
pub mod url;
mod status;
mod taskstatus;
mod templates;
mod validate;
pub mod writes;

pub use agents::{AgentProfile, is_valid_agent_id};
pub use apply::{
    ApplyOptions, ApplyReport, ApplySpec, CardPlacement, CommentSpec, DepSpec, FrameSpec, explain_spec_error, LinkSpec, Place, StageSpec,
    UnlinkSpec,
};
pub use board::BOARD_FORMAT;
pub use check::{run_check, run_check_logged};
pub use taskstatus::{TaskStatus, TaskStep};
pub use templates::{TemplateInfo, list_templates, load_template, user_templates_dir};
pub use claims::{CONNECTED_WITHIN_SECS, Claim, ClaimView, Delegation, STALE_AFTER_SECS, DEFAULT_CLAIM_TTL_SECS, MAX_CLAIM_TTL_SECS, SILENT_AFTER_SECS};
pub use log::{LogEntry, Quota, Usage, UsageSummary};
pub use fsutil::{now_rfc3339, now_secs, write_file_atomic};
pub use hash::hash_bytes;
pub use next::NextTask;
pub use proposals::{Decision, DecisionState, FileChange, Proposal, ProposalFilter};
pub use protocol::{PROTOCOL, capabilities};
pub use session::{MAX_STAGE_SESSIONS, SessionRef, SessionState};
pub use validate::Issue;
pub use error::{Error, Result};
pub use evidence::{Evidence, Rerun, RerunResult};
pub use history::{HistoryEntry, HistoryFile};
pub use import::ImportReport;
pub use keygen::generate_key;
pub use model::{
    AgentChanges, Board, Comment, Dep, GitConfig, Priority, ProjectConfig, Stage, TelegramConfig, StageKind, StageMeta, StageView, Status,
    Approval, ApprovalState, DecisionOption, InboxKind, Task, TaskDecision, TaskInfo, TaskKind, Who,
};
pub use agenda::{Agenda, AgendaItem, Digest, SilentClaim, Stuck, add_days, date_to_days, days_to_date, today_utc};
pub use export::html_escape;
pub use quickadd::{Draft, parse as parse_quick_add};
pub use schedule::{Schedule, ScheduleItem};
pub use approvals::{ApprovalView, DecisionView, InboxItem, Waiting};
pub use report::{DoneRow, Report, resolve_lang, system_lang};
pub use review::{Finding, MAX_FINDINGS, NewFinding, Review, Severity};
pub use shots::{MAX_SHOT_BYTES, MAX_SHOTS, Shot};
pub use project::Project;
pub use stagefile::{is_valid_key, stage_key_of};
pub use status::{compute_statuses, plan_sorted, stage_views};
