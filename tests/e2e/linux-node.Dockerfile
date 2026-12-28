# A pretend Linux machine for testing on one computer: Ubuntu booting
# systemd, so the real Linux node setup file installs the spawn-agent
# service exactly as on a Linux machine. Used by tests/e2e/linux-nodes.sh.
FROM ubuntu:24.04

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        systemd systemd-sysv ca-certificates python3 \
    && rm -rf /var/lib/apt/lists/* \
    # Units that need real hardware or a console; a container has neither.
    && systemctl mask systemd-udevd.service systemd-udev-trigger.service \
        systemd-modules-load.service getty.target console-getty.service

# systemd shuts down cleanly on this signal (`docker stop`).
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
