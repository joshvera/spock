//! The report timer. On bare wasm, the host measures the call instead
//! (RFD0011). Reading std's clock there would trap before solving a VC.

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub(crate) use std::time::Instant as Started;

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
#[derive(Clone, Copy)]
pub(crate) struct Started;

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
impl Started {
    pub(crate) fn now() -> Self {
        Self
    }

    pub(crate) fn elapsed(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
}
