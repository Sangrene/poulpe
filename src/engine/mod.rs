//! Core orchestration engine: tmux hosting, DAG planning, actions, post-stages, and batch pools.

pub mod actions;
pub mod check;
pub mod plan;
pub mod pool;
pub mod stages;
pub mod tmux;
