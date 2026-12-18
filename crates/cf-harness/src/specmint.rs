//! Retired bundled Specmint (`[NS-05]`). ConsensFlow embeds, places and injects no Specmint
//! skill: specs are Native Specs. Kept only so that `SpecsGet` still answers with the shape it
//! always had, naming no bundled skill.

use cf_proto::BundledSpecmint;

/// No bundled Specmint: no version and no variants.
pub fn bundled_specmint() -> BundledSpecmint {
    BundledSpecmint { version: None, variants: Vec::new() }
}
