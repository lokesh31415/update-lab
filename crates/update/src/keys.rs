// SPDX-License-Identifier: GPL-3.0-or-later
//! The minisign public keys release manifests may be signed with.
//!
//! The secret key is kept by the project owner and, for the release workflow,
//! in the repository secret `FERROSCHEM_UPDATE_KEY` (ADR 0036). To change keys
//! without stranding installed copies, ship a release that trusts both the
//! old and the new key, sign later releases with the new one, and drop the
//! old key after a while.

/// Base64 minisign public keys (the second line of a `.pub` file).
pub const TRUSTED: &[&str] = &["RWTTedMVDndxC8+Fv6sp/EHyJGxg0Va+Et5+tS3DNM7qNks8eCDnvSPD"];
