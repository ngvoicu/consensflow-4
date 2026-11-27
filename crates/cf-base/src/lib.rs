//! What every ConsensFlow 4 crate shares and none keeps a copy of: the environment as the
//! process found it, read once and handed down (`env`), and the time of day, read in one
//! place (`time`).

pub mod env;
pub mod time;
