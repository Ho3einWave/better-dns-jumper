use crate::error::{AppError, AppResult};
use crate::platform;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

pub fn get_interface_dns_info(interface_idx: u32) -> AppResult<InterfaceDnsInfo> {
    let interfaces = platform::list_interfaces()?;
    interfaces
        .into_iter()
        .find(|i| i.interface_index == interface_idx)
        .map(|i| InterfaceDnsInfo {
            interface_index: i.interface_index,
            interface_name: i.name,
            // Windows reports both families, and most machines carry its default
            // site-local IPv6 anycast servers even when the user has configured none.
            // Showing those in the UI would be noise.
            dns_servers: i
                .dns_servers
                .into_iter()
                .filter(|s| {
                    s.parse::<IpAddr>()
                        .map(|ip| !platform::is_default_ipv6_anycast(&ip))
                        .unwrap_or(true)
                })
                .collect(),
        })
        .ok_or(AppError::InterfaceNotFound(interface_idx))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InterfaceDnsInfo {
    pub interface_index: u32,
    pub dns_servers: Vec<String>,
    pub interface_name: String,
}
