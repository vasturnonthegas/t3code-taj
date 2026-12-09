//! Branch toolbar, git actions and worktree setup progress (web `BranchToolbar`,
//! `GitActionsControl`, `WorktreeSetupCard`; R3 feature F16).
//!
//! - [`GitToolbar`] sits under a composer. For a thread it shows the checkout's branch, worktree,
//!   dirty and ahead/behind state from `subscribeVcsStatus`, switches or creates branches
//!   (`vcs.switchRef`, `vcs.createRef` + `thread.metadata.update`), and runs commit / push /
//!   create-PR through `git.runStackedAction` with the web's rules, file selection and
//!   default-branch confirmation. For a new-thread draft it picks Current checkout or New
//!   worktree and the branch, which the composer sends as the launch's `workspaceStrategy`.
//! - [`WorktreeSetupView`] shows `subscribeWorktreeSetup` progress for a thread in a worktree.
//! - Streams are open only while their view shows a target; `git.runStackedAction` is never resent
//!   after a dropped socket (`Resume::Once`).
//! - Not ported: publishing a repository with no remote, checking a pull request out into a
//!   thread, multi-repository task folders, and environment (machine) selection.

pub mod setup;
pub mod status;
mod toolbar;
pub mod wire;

pub use setup::WorktreeSetupView;
pub use toolbar::{GitToolbar, ToolbarTarget};
