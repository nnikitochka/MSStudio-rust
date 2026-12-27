use std::net::IpAddr;

use super::{Check, ProcessOwner};

#[cfg(target_os = "linux")]
mod linux;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Address {
    Any,
    Ip(IpAddr),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Observation {
    pub(super) inode: u64,
    pub(super) address: Option<IpAddr>,
    pub(super) owner: Option<ProcessOwner>,
}

pub(super) fn check(target: (Address, u16)) -> Check<Observation> {
    #[cfg(target_os = "linux")]
    {
        linux::check(target)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = target;
        Check::Unknown
    }
}
