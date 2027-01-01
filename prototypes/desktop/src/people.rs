//! Made-up computers.

pub struct Computer {
    pub name: &'static str,
    pub system: &'static str,
    pub code: &'static str,
    pub online: bool,
    pub windows: bool,
    pub asks: bool,
    pub processor: &'static str,
    pub memory: &'static str,
    pub up: &'static str,
    pub ran: &'static [(&'static str, &'static str)],
}

const SPOOLER: &str = "\
Status   Name      DisplayName
------   ----      -----------
Stopped  Spooler   Print Spooler";

pub fn computers() -> Vec<Computer> {
    let computer = |name, system, code, online, windows| Computer {
        name,
        system,
        code,
        online,
        windows,
        asks: false,
        processor: if online { "12%" } else { "–" },
        memory: if online { "6.1 of 16 GB" } else { "–" },
        up: if online { "3 days" } else { "–" },
        ran: &[],
    };
    let mut all = vec![
        computer("Grace’s laptop", "Windows 11", "813 542 116", true, true),
        computer("Front desk", "Windows 11", "407 228 951", true, true),
        computer("Studio PC", "Windows 10", "562 019 348", true, true),
        computer("Build 01", "Ubuntu 24.04", "290 667 415", true, false),
        computer(
            "Warehouse scanner",
            "Windows 11",
            "738 105 264",
            false,
            true,
        ),
        computer("Backup server", "Debian 12", "951 380 772", true, false),
        computer("Meeting room", "Windows 11", "126 894 503", false, true),
    ];
    all[0].asks = true;
    all[0].ran = &[
        ("Get-Service Spooler", SPOOLER),
        ("Start-Service Spooler", ""),
        ("(Get-Service Spooler).Status", "Running"),
    ];
    all[3].ran = &[("uptime -p", "up 3 days, 4 hours, 12 minutes")];
    all
}
