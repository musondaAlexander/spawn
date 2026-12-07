//! Heartbeat health summary (full health reports arrive in S8).

use spawn_proto::HealthSummary;
use sysinfo::System;

/// Keeps a `System` between samples so CPU usage is measured over the
/// heartbeat interval rather than an instant. If the OS probe is unavailable,
/// heartbeats still flow with zeroed figures: liveness matters more.
pub(crate) struct HealthProbe {
    system: Option<System>,
}

impl HealthProbe {
    pub(crate) fn new() -> Self {
        let system = match System::new() {
            Ok(mut system) => {
                system.refresh_cpu_usage();
                Some(system)
            }
            Err(err) => {
                tracing::warn!(%err, "system probe unavailable; heartbeats carry no health data");
                None
            }
        };
        Self { system }
    }

    pub(crate) fn sample(&mut self) -> HealthSummary {
        let uptime_s = System::uptime().unwrap_or(0);
        let Some(system) = self.system.as_mut() else {
            return HealthSummary {
                uptime_s,
                cpu_percent: 0.0,
                mem_used_bytes: 0,
                mem_total_bytes: 0,
            };
        };
        system.refresh_cpu_usage();
        system.refresh_memory();
        HealthSummary {
            uptime_s,
            cpu_percent: system.global_cpu_usage(),
            mem_used_bytes: system.used_memory(),
            mem_total_bytes: system.total_memory(),
        }
    }
}
