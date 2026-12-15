//! Content-addressed, distributed-proof-friendly UNSAT certificates and clause sharing.
//!
//! Designed for both local incremental reuse (`spock check --symbolic`, `spock prove`) and
//! untrusted remote workers (Cloudflare Workers / Containers / R2 / KV):
//! - [`ProofCert`] packages a BLAKE3 query digest with a DRAT-trimmed [`ProofTrace`] that any
//!   coordinator or peer can independently verify in milliseconds via [`ProofCert::verify`].
//! - [`CertCache`] is a content-addressed in-memory cache of verified `Unsat` certificates,
//!   preventing repeated solving of structurally identical VCs or sub-queries.
//! - [`SharedLemmaBundle`] packages canonical base-scope learned clauses keyed by the shared
//!   base-formula digest so parallel workers solving distinct obligations over the same model
//!   can deterministically share low-LBD glue lemmas.

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use spock_cache::Digest;

use crate::native::proof::ProofTrace;

/// Self-contained, serializable, RUP-verifiable UNSAT certificate keyed by BLAKE3 query digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofCert {
    /// BLAKE3 digest of the canonical query (declarations + assertions).
    pub query_digest: Digest,
    /// DRAT-trimmed propositional + theory-lemma RUP proof trace.
    pub proof: ProofTrace,
}

impl ProofCert {
    /// Builds a trimmed, independently verifiable certificate from a raw `Unsat` proof trace.
    pub fn from_trace(query_digest: Digest, raw: &ProofTrace) -> Self {
        let proof = raw.trim();
        Self { query_digest, proof }
    }

    /// Independently verifies that this certificate's proof derives `⊥` via RUP.
    pub fn verify(&self) -> bool {
        self.proof.verify_propositional()
    }

    /// Total clauses + steps stored in this trimmed certificate.
    pub fn clause_count(&self) -> usize {
        self.proof.original_clauses.len()
            + self.proof.theory_lemmas.len()
            + self.proof.rup_steps.len()
    }
}

/// Portable bundle of canonical low-LBD base-scope clauses shareable across distributed workers
/// solving distinct obligations over the same base transition system / preamble.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedLemmaBundle {
    /// BLAKE3 digest of the shared base formula (preamble + base assertions).
    pub base_digest: Digest,
    /// Learned unit/short SMT-LIB2 clauses (`(or ...)` or single literal) provably implied by base.
    pub smt_clauses: Vec<String>,
}

/// Content-addressed cache of verified `Unsat` proof certificates.
#[derive(Debug, Default)]
pub struct CertCache {
    entries: FxHashMap<Digest, ProofCert>,
    hits: u64,
    misses: u64,
}

impl CertCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Computes a canonical BLAKE3 digest for a sequence of SMT-LIB2 chunks (e.g. preamble + query).
    pub fn digest_chunks(chunks: &[&str]) -> Digest {
        Digest::of(&("spock_smt_native_cert_v1", chunks))
    }

    /// Looks up a previously verified `Unsat` certificate for `digest`.
    pub fn get(&mut self, digest: &Digest) -> Option<&ProofCert> {
        if let Some(cert) = self.entries.get(digest) {
            self.hits += 1;
            Some(cert)
        } else {
            self.misses += 1;
            None
        }
    }

    /// Inserts a certificate after verifying its RUP proof. Returns `true` if accepted.
    pub fn insert_verified(&mut self, cert: ProofCert) -> bool {
        if !cert.verify() {
            return false;
        }
        self.entries.insert(cert.query_digest, cert);
        true
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdcl::Lit;
    use crate::native::sat::{CdclResult, CdclT, NoTheory};

    #[test]
    fn proof_cert_trims_verifies_and_detects_tampering() {
        let mut s = CdclT::new();
        let pigeons = 5;
        let holes = 4;
        let mut x = vec![vec![0u32; holes]; pigeons];
        for row in &mut x {
            for cell in row {
                *cell = s.fresh_var();
            }
        }
        for row in &x {
            s.add_clause(row.iter().map(|&v| Lit::pos(v)).collect());
        }
        for h in 0..holes {
            for p1 in 0..pigeons {
                for p2 in (p1 + 1)..pigeons {
                    s.add_clause(vec![Lit::neg(x[p1][h]), Lit::neg(x[p2][h])]);
                }
            }
        }
        // Add irrelevant dummy clauses that must be stripped by trimming.
        let d0 = s.fresh_var();
        let d1 = s.fresh_var();
        for _ in 0..20 {
            s.add_clause(vec![Lit::pos(d0), Lit::pos(d1)]);
        }

        let CdclResult::Unsat(raw) = s.solve(&mut NoTheory) else {
            panic!("PHP(5,4) must be UNSAT");
        };
        let digest = CertCache::digest_chunks(&["php54"]);
        let cert = ProofCert::from_trace(digest, &raw);
        assert!(cert.verify(), "trimmed certificate must pass independent RUP verification");
        assert!(
            cert.clause_count()
                < raw.original_clauses.len() + raw.theory_lemmas.len() + raw.rup_steps.len(),
            "trimming must drop irrelevant clauses"
        );

        let mut cache = CertCache::new();
        assert!(cache.insert_verified(cert.clone()));
        assert!(cache.get(&digest).is_some());
        assert_eq!(cache.hits(), 1);

        // Tamper with the certificate by dropping the final empty clause.
        let mut tampered = cert;
        tampered.proof.rup_steps.pop();
        assert!(!tampered.verify(), "tampered certificate must be rejected");
        assert!(!cache.insert_verified(tampered));
    }
}
