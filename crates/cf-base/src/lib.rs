//! What every ConsensFlow 4 crate shares and none keeps a copy of: the environment as the
//! process found it, read once and handed down (`env`), the time of day, read in one
//! place (`time`), and how a folder a person wrote is read (`paths`).

pub mod env;
pub mod paths;
pub mod time;
