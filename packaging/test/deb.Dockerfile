# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

ARG BASE
FROM ${BASE}
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y systemd systemd-sysv dbus curl procps iproute2 python3 && rm -f /usr/sbin/policy-rc.d
CMD ["/sbin/init"]
